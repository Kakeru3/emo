//! One bidirectional private conversation. No listener and no way to attach.
use super::{
    Permit, Plan, Supervisor, identity_hash,
    process::{Identity, OwnedChild, create, holder, now, poll},
};
use anyhow::{Context, Result, bail, ensure};
use persistence::Writer;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsRawFd, RawFd},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};

const WINDOW: i64 = 600_000_000;
const ACK_WAIT: i64 = 750_000_000;
const FRAME_LIMIT: usize = 4096;
pub const CHILD_ARGUMENT: &str = "--local-receiver-v1";

/// Deterministic fault controls for the synthetic reference only.
#[derive(PartialEq, Eq, Serialize, Deserialize, Debug, Copy, Clone)]
pub enum Mode {
    Normal,
    HoldAck,
    LoseAck,
    RetainWitness,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
pub(super) struct Request {
    hash: String,
    connection: String,
    since: i64,
}

#[derive(Serialize, Deserialize, Debug, Copy, Clone, PartialEq, Eq)]
pub enum Signal {
    Start,
    BackendLost,
}

#[derive(Serialize, Deserialize)]
enum CommandLine {
    Ask(String, Mode),
    Apply(Request, Signal),
    ReleaseAck,
    Quit,
}

#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct Observation {
    request: Request,
    pub signal: Signal,
    pub before: i64,
    pub after: i64,
    pub accepted: bool,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Ready(Identity),
    Requested(Request),
    Observed(Observation),
}

fn send(writer: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() < FRAME_LIMIT, "private frame too long");
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

/// One buffer per pipe for the lifetime of the connection. Read from both
/// this buffer and any stdio buffer before polling for additional bytes.
struct Frames {
    pending: Vec<u8>,
}

impl Frames {
    fn new(reader: &impl AsRawFd) -> Result<Self> {
        let fd = reader.as_raw_fd();
        // SAFETY: the reader owns the sole read endpoint. Preserve its flags
        // and bound even a truncated line from a writer that remains open.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        Ok(Self {
            pending: Vec::with_capacity(FRAME_LIMIT),
        })
    }

    fn next<T: DeserializeOwned>(
        &mut self,
        reader: &mut (impl Read + AsRawFd),
        mut deadline: Option<i64>,
    ) -> Result<Option<T>> {
        let mut chunk = [0u8; FRAME_LIMIT];
        loop {
            let at = now()?;
            ensure!(deadline.is_none_or(|end| at < end), "ACK timeout");
            if let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
                let frame = serde_json::from_slice(&self.pending[..=end])?;
                self.pending.drain(..=end);
                if let Some(limit) = deadline {
                    ensure!(now()? <= limit, "ACK timeout");
                }
                return Ok(Some(frame));
            }
            let space = FRAME_LIMIT - self.pending.len();
            ensure!(space != 0, "private frame too long");
            // An idle child may wait for a command. Once a fragment arrives,
            // further fragments never reset its deadline.
            if !self.pending.is_empty() && deadline.is_none() {
                deadline = Some(at + ACK_WAIT);
            }
            match reader.read(&mut chunk[..space]) {
                Ok(0) => {
                    ensure!(self.pending.is_empty(), "incomplete private frame");
                    return Ok(None);
                }
                Ok(n) => self.pending.extend_from_slice(&chunk[..n]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    let wait = match deadline {
                        Some(end) => {
                            let remaining = end - now()?;
                            ensure!(remaining > 0, "ACK timeout");
                            Duration::from_nanos(remaining as u64)
                        }
                        None => Duration::from_secs(3600),
                    };
                    ensure!(
                        poll(reader.as_raw_fd(), wait)? || deadline.is_none(),
                        "ACK timeout"
                    );
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn reply(&mut self, reader: &mut (impl Read + AsRawFd), deadline: i64) -> Result<Reply> {
        self.next(reader, Some(deadline))?.context("missing reply")
    }

    fn observation(
        &mut self,
        reader: &mut (impl Read + AsRawFd),
        request: &Request,
        deadline: i64,
    ) -> Result<Observation> {
        let Reply::Observed(r) = self.reply(reader, deadline)? else {
            bail!("wrong ack")
        };
        let end = now()?;
        ensure!(
            &r.request == request
                && request.since <= r.before
                && r.before <= r.after
                && r.after <= end
                && end <= deadline
                && (!r.accepted
                    || (fresh(request.since, r.before) && fresh(request.since, r.after))),
            "ACK mismatch"
        );
        Ok(r)
    }
}

/// The stop is sent immediately, even if the start ACK is still queued,
/// deliberately held, or lost. Only one start can precede this stop reply.
#[derive(Default)]
struct Responses {
    start: Option<(bool, i64)>,
    loss_sent: bool,
    first_stop: Option<i64>,
}

impl Responses {
    fn record_start(&mut self, r: &Observation, sent: i64) -> Result<()> {
        ensure!(
            self.start.is_none()
                && r.signal == Signal::Start
                && sent <= r.before
                && now()? <= sent + ACK_WAIT
                && self.first_stop.is_none_or(|t| r.after <= t),
            "unexpected start ACK"
        );
        self.start = Some((r.accepted, r.after));
        Ok(())
    }

    fn stop(
        &mut self,
        mode: Mode,
        start_sent: i64,
        stop_sent: i64,
        mut receive: impl FnMut(i64) -> Result<Observation>,
    ) -> Result<bool> {
        let repeated = std::mem::replace(&mut self.loss_sent, true);
        let deadline = stop_sent + ACK_WAIT;
        let suppressed = matches!(mode, Mode::HoldAck | Mode::LoseAck);
        // The normal child always replies to Start first. Neither a
        // subsequent send nor a partial frame may renew that earlier wait.
        let pending = self.start.is_none() && !suppressed;
        let mut r = receive(if pending {
            deadline.min(start_sent + ACK_WAIT)
        } else {
            deadline
        })?;
        if r.signal == Signal::Start {
            ensure!(
                !repeated && (pending || !r.accepted),
                "unexpected start ACK"
            );
            self.record_start(&r, start_sent)?;
            r = receive(deadline)?;
        } else {
            ensure!(!pending, "missing start ACK");
        }
        ensure!(
            r.signal == Signal::BackendLost
                && stop_sent <= r.before
                && self.start.is_none_or(|(_, end)| end <= r.before),
            "unexpected stop reply"
        );
        let started = self.start.map_or(suppressed, |(accepted, _)| accepted);
        ensure!(
            !r.accepted || (!repeated && started),
            "invalid stop acceptance"
        );
        self.first_stop.get_or_insert(r.before);
        Ok(r.accepted)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Waiting,
    Started,
    Stopped,
    Expired,
}

fn fresh(since: i64, at: i64) -> bool {
    at.checked_sub(since)
        .is_some_and(|n| (0..WINDOW).contains(&n))
}

struct Local {
    bound: Request,
    phase: Phase,
}

impl Local {
    fn apply(
        &mut self,
        request: Request,
        signal: Signal,
        audit: &mut impl Write,
        mut clock: impl FnMut() -> Result<i64>,
    ) -> Result<Observation> {
        let matching = self.bound == request;
        let next = match (&self.phase, signal) {
            (Phase::Waiting, Signal::Start) => Some((Phase::Started, b"S\n")),
            (Phase::Started, Signal::BackendLost) => Some((Phase::Stopped, b"T\n")),
            _ => None,
        };
        let mut accepted = false;
        let before = clock()?;
        if matching && let Some((phase, pulse)) = next {
            if fresh(request.since, before) {
                // The write itself is the entire harmless local action.
                audit.write_all(pulse)?;
                self.phase = phase;
                accepted = true;
            } else {
                self.phase = Phase::Expired;
            }
        }
        let after = clock()?;
        let observed = Observation {
            request,
            signal,
            before,
            after,
            accepted,
        };
        send(audit, &observed)?;
        ensure!(
            before <= after && (!accepted || fresh(observed.request.since, after)),
            "ambiguous local time interval"
        );
        Ok(observed)
    }
}

/// Dispatch this directly on CHILD_ARGUMENT in a trusted, single-threaded
/// executable. No DB code, environment, forwarding, inherited network or exec.
pub fn child_main() -> Result<()> {
    let fd: RawFd = env::args().nth(2).context("holder fd")?.parse()?;
    super::process::protect_descriptors(fd)?;
    ensure!(
        env::vars_os().next().is_none(),
        "unexpected child environment"
    );
    let identity = Identity::observe(std::process::id() as i32, fd)?;
    let connection = identity.connection.clone();
    let mut output = io::stdout().lock();
    send(&mut output, &Reply::Ready(identity))?;
    serve(
        &mut io::stdin().lock(),
        &mut output,
        &mut io::stderr().lock(),
        &connection,
        now,
    )
}

fn serve(
    input: &mut (impl Read + AsRawFd),
    output: &mut impl Write,
    audit: &mut impl Write,
    connection: &str,
    mut clock: impl FnMut() -> Result<i64>,
) -> Result<()> {
    let mut frames = Frames::new(input)?;
    let mut local = None;
    let mut held = None;
    let mut fault = Mode::Normal;
    while let Some(command) = frames.next(input, None)? {
        match command {
            CommandLine::Ask(hash, mode) if local.is_none() => {
                fault = mode;
                let request = Request {
                    hash,
                    connection: connection.to_owned(),
                    since: clock()?,
                };
                send(audit, &request)?;
                local = Some(Local {
                    bound: Request {
                        hash: request.hash.clone(),
                        connection: connection.to_owned(),
                        since: request.since,
                    },
                    phase: Phase::Waiting,
                });
                send(output, &Reply::Requested(request))?;
            }
            CommandLine::Apply(request, signal) => {
                let observation = local
                    .as_mut()
                    .context("missing local request")?
                    .apply(request, signal, audit, &mut clock)?;
                if observation.accepted
                    && signal == Signal::Start
                    && matches!(fault, Mode::HoldAck | Mode::LoseAck)
                {
                    if fault == Mode::HoldAck {
                        held = Some(observation);
                    }
                } else {
                    send(output, &Reply::Observed(observation))?;
                }
            }
            CommandLine::ReleaseAck => send(
                output,
                &Reply::Observed(held.take().context("no held ack")?),
            )?,
            CommandLine::Quit => return Ok(()),
            _ => bail!("duplicate request"),
        }
    }
    // The sole supervisor went away. Do not seek a replacement.
    Ok(())
}

/// Owns both the process and its only control endpoint. The published plan
/// and historical records cannot be opened as a receiver.
pub struct Receiver {
    child: OwnedChild,
    pub(crate) plan: Plan,
    pub(crate) since: Option<i64>,
    pub(crate) backend: Option<i32>,
    pub(crate) audit: PathBuf,
    hold_fd: RawFd,
    retained: Option<File>,
    mode: Mode,
    pub(crate) delivery: Option<(i64, i64)>,
    frames: Frames,
    responses: Responses,
}

impl Receiver {
    pub fn launch(
        db: &Supervisor,
        area: &Path,
        writer: Writer<'_>,
        revision: i64,
        id: &str,
        mode: Mode,
    ) -> Result<Self> {
        let (holder, connection) = holder(area)?;
        let audit = area.join(format!("{connection}.audit"));
        let hold_fd = holder.as_raw_fd();
        let mut command = Command::new(env::current_exe()?);
        command
            .arg(CHILD_ARGUMENT)
            .arg(hold_fd.to_string())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(create(&audit)?);
        let mut child = OwnedChild::spawn(command, hold_fd)?;
        let retained = (mode == Mode::RetainWitness).then_some(holder);
        let stdout = child.child.stdout.as_mut().context("missing reply pipe")?;
        let mut frames = Frames::new(stdout)?;
        let Reply::Ready(identity) = frames.reply(stdout, now()? + 5_000_000_000)? else {
            bail!("not ready")
        };
        child.live()?;
        ensure!(
            identity.connection == connection
                && identity == Identity::observe(child.child.id() as i32, hold_fd)?,
            "wrong receiver"
        );
        let plan = Plan::new(db, writer, revision, id, identity);
        let receiver = Self {
            child,
            plan,
            since: None,
            backend: None,
            audit,
            hold_fd,
            retained,
            mode,
            delivery: None,
            frames,
            responses: Responses::default(),
        };
        receiver.inspect()?;
        receiver.original()?;
        Ok(receiver)
    }

    pub fn inspect(&self) -> Result<Vec<String>> {
        self.child.live()?;
        self.plan
            .receiver
            .inspect(&self.child.child, self.hold_fd, &self.audit)
    }

    pub fn original(&self) -> Result<Vec<u8>> {
        self.plan.encode()
    }
    pub fn pid(&self) -> u32 {
        self.child.child.id()
    }
    pub fn audit(&self) -> &Path {
        &self.audit
    }
    pub fn release_witness_copy(&mut self) {
        self.retained = None;
    }

    fn write(&mut self, line: CommandLine) -> Result<()> {
        send(
            self.child.child.stdin.as_mut().context("disconnected")?,
            &line,
        )
    }

    /// The child, not the DB or supervisor, starts the 600 ms clock.
    pub fn ask(&mut self) -> Result<i64> {
        ensure!(self.since.is_none(), "already requested");
        let hash = identity_hash(&self.original()?);
        let before = now()?;
        self.write(CommandLine::Ask(hash.clone(), self.mode))?;
        let stdout = self
            .child
            .child
            .stdout
            .as_mut()
            .context("missing reply pipe")?;
        let Reply::Requested(r) = self.frames.reply(stdout, before + WINDOW)? else {
            bail!("wrong request")
        };
        ensure!(
            r.connection == self.plan.receiver.connection
                && r.hash == hash
                && (before..=now()?).contains(&r.since),
            "request mismatch"
        );
        self.since = Some(r.since);
        Ok(r.since)
    }

    fn request(&self) -> Result<Request> {
        Ok(Request {
            hash: identity_hash(&self.original()?),
            connection: self.plan.receiver.connection.clone(),
            since: self.since.context("no request")?,
        })
    }

    /// Consumes the unique grant. There is no retry after a write error.
    pub fn present(&mut self, permit: Permit) -> Result<()> {
        ensure!(
            self.delivery.is_none() && self.request()? == permit.request,
            "wrong grant"
        );
        self.inspect()?;
        self.delivery = Some((permit.ticket, now()?));
        self.backend = Some(permit.backend);
        self.write(CommandLine::Apply(permit.request, Signal::Start))
    }

    pub(crate) fn ack(&mut self) -> Result<Observation> {
        let (_, sent) = self.delivery.context("not sent")?;
        let request = self.request()?;
        if self.mode == Mode::HoldAck {
            self.write(CommandLine::ReleaseAck)?;
        }
        let stdout = self
            .child
            .child
            .stdout
            .as_mut()
            .context("missing reply pipe")?;
        let ack = self.frames.observation(stdout, &request, sent + ACK_WAIT)?;
        self.responses.record_start(&ack, sent)?;
        ensure!(
            ack.accepted && fresh(ack.request.since, now()?),
            "late or negative acknowledgement"
        );
        Ok(ack)
    }

    pub(crate) fn acknowledged(&self) -> bool {
        matches!(self.responses.start, Some((true, _)))
    }

    pub(crate) fn loss_sent(&self) -> bool {
        self.responses.loss_sent
    }

    pub(crate) fn disconnected(&mut self) -> Result<bool> {
        let (_, sent) = self.delivery.context("not sent")?;
        let request = self.request()?;
        let stop_sent = now()?;
        self.write(CommandLine::Apply(self.request()?, Signal::BackendLost))?;
        let stdout = self
            .child
            .child
            .stdout
            .as_mut()
            .context("missing reply pipe")?;
        self.responses.stop(self.mode, sent, stop_sent, |deadline| {
            self.frames.observation(stdout, &request, deadline)
        })
    }

    fn rejected(&mut self, request: Request, signal: Signal, sent: i64) -> Result<()> {
        let stdout = self
            .child
            .child
            .stdout
            .as_mut()
            .context("missing reply pipe")?;
        let r = self.frames.observation(stdout, &request, sent + ACK_WAIT)?;
        ensure!(
            r.signal == signal && sent <= r.before && !r.accepted,
            "expected rejection"
        );
        Ok(())
    }

    /// Exercise rejections only. No public API to present a current unspent
    /// grant, or trigger a first stop, from an archive.
    #[doc(hidden)]
    pub fn reject_late(&mut self, previous: &Receiver, signal: Signal) -> Result<()> {
        ensure!(
            self.plan.receiver.connection != previous.plan.receiver.connection
                && previous.delivery.is_some(),
            "requires different previous receiver"
        );
        let sent = now()?;
        self.write(CommandLine::Apply(previous.request()?, signal))?;
        self.rejected(previous.request()?, signal, sent)
    }

    #[doc(hidden)]
    pub fn check_duplicate_start(&mut self) -> Result<()> {
        ensure!(self.acknowledged(), "not acknowledged");
        let sent = now()?;
        self.write(CommandLine::Apply(self.request()?, Signal::Start))?;
        self.rejected(self.request()?, Signal::Start, sent)
    }

    pub fn signal(&self) -> Result<()> {
        self.child.signal()
    }
    pub fn reap(&mut self) -> Result<ExitStatus> {
        self.child.reap()
    }
    pub fn finish(&mut self) -> Result<()> {
        self.write(CommandLine::Quit)?;
        ensure!(self.reap()?.success(), "receiver failed");
        Ok(())
    }
}

pub(super) fn grant(receiver: &Receiver, ticket: i64, backend: i32) -> Result<Permit> {
    Ok(Permit {
        ticket,
        backend,
        request: receiver.request()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            connection: "bound".into(),
            hash: "hash".into(),
            since: 12,
        }
    }

    // Model StdinLock read-ahead on a real pipe. The split size is
    // deterministic and independent of scheduling or pipe write boundaries.
    struct Split {
        input: io::BufReader<io::PipeReader>,
        size: usize,
    }

    impl Read for Split {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            let n = bytes.len().min(self.size);
            self.input.read(&mut bytes[..n])
        }
    }

    impl AsRawFd for Split {
        fn as_raw_fd(&self) -> RawFd {
            self.input.get_ref().as_raw_fd()
        }
    }

    fn pipe(size: usize) -> Result<(Split, io::PipeWriter)> {
        let (read, write) = io::pipe()?;
        Ok((
            Split {
                input: io::BufReader::new(read),
                size,
            },
            write,
        ))
    }

    // Regression control. The former one-line reader discarded any bytes
    // following the newline, including the second complete message.
    fn old_read(input: impl Read) -> Result<Vec<u8>> {
        use io::BufRead;
        let mut bytes = Vec::new();
        io::BufReader::new(input.take(FRAME_LIMIT as u64)).read_until(b'\n', &mut bytes)?;
        Ok(bytes)
    }

    #[test]
    fn adjacent_commands_and_replies_survive_read_ahead_and_fragmentation() -> Result<()> {
        for (mode, release_now) in [
            (Mode::Normal, false),
            (Mode::HoldAck, true),
            (Mode::HoldAck, false),
            (Mode::LoseAck, false),
        ] {
            for size in [FRAME_LIMIT, 1] {
                let t = now()?;
                let req = || Request {
                    since: t,
                    ..request()
                };
                let mut commands = Vec::new();
                send(&mut commands, &CommandLine::Apply(req(), Signal::Start))?;
                if release_now {
                    send(&mut commands, &CommandLine::ReleaseAck)?;
                }
                send(
                    &mut commands,
                    &CommandLine::Apply(req(), Signal::BackendLost),
                )?;

                let (mut legacy, mut writes) = pipe(size)?;
                writes.write_all(&commands)?;
                drop(writes);
                assert!(matches!(
                    serde_json::from_slice(&old_read(&mut legacy)?)?,
                    CommandLine::Apply(_, Signal::Start)
                ));
                assert_eq!(old_read(&mut legacy)?.is_empty(), size == FRAME_LIMIT);

                let (mut input, mut tx) = pipe(size)?;
                send(&mut tx, &CommandLine::Ask("hash".into(), mode))?;
                tx.write_all(&commands)?;
                send(&mut tx, &CommandLine::Apply(req(), Signal::BackendLost))?;
                let deferred = mode == Mode::HoldAck && !release_now;
                if deferred {
                    send(&mut tx, &CommandLine::ReleaseAck)?;
                }
                send(&mut tx, &CommandLine::Quit)?;
                drop(tx);
                let (mut output, mut replies) = pipe(size)?;
                let mut audit = Vec::new();
                serve(&mut input, &mut replies, &mut audit, "bound", || Ok(t))?;
                let pulses: String = std::str::from_utf8(&audit)?
                    .lines()
                    .filter(|s| matches!(*s, "S" | "T"))
                    .collect();
                assert_eq!(pulses, "ST");

                // Keep the writer open with no further bytes. An extra poll
                // before consuming buffered replies would time out here.
                let mut frames = Frames::new(&output)?;
                assert!(
                    matches!(frames.reply(&mut output,t+ACK_WAIT)?,Reply::Requested(r) if r==req())
                );
                let mut state = Responses::default();
                let mut read = |end| frames.observation(&mut output, &req(), end);
                if release_now {
                    state.record_start(&read(t + ACK_WAIT)?, t)?;
                }
                assert!(state.stop(mode, t, t, &mut read)?);
                assert!(!state.stop(mode, t, t, &mut read)?);
                assert_eq!(state.start.is_some(), mode == Mode::Normal || release_now);
                if deferred {
                    state.record_start(&read(t + ACK_WAIT)?, t)?;
                }
                assert_eq!(state.start, (mode != Mode::LoseAck).then_some((true, t)));
                drop(replies);
                assert!(frames.next::<Reply>(&mut output, None)?.is_none());
            }
        }
        Ok(())
    }

    fn observed(request: Request, signal: Signal, at: i64) -> Reply {
        Reply::Observed(Observation {
            request,
            signal,
            before: at,
            after: at,
            accepted: true,
        })
    }

    #[test]
    fn queued_start_before_stop_uses_one_deadline_even_on_separate_writes() -> Result<()> {
        for separate in [false, true] {
            let t = now()?;
            let sent = t - 100_000_000;
            let req = || Request {
                since: sent,
                ..request()
            };
            let start = observed(req(), Signal::Start, sent);
            let stop = observed(req(), Signal::BackendLost, t);
            let (mut legacy, mut old_tx) = pipe(FRAME_LIMIT)?;
            send(&mut old_tx, &start)?;
            if !separate {
                send(&mut old_tx, &stop)?;
            }
            let Reply::Observed(first) = serde_json::from_slice(&old_read(&mut legacy)?)? else {
                bail!("control")
            };
            // The previous single-reply matcher would reject even if both
            // frames were individually readable.
            assert_ne!(first.signal, Signal::BackendLost);
            if separate {
                send(&mut old_tx, &stop)?;
            }
            drop(old_tx);
            assert_eq!(old_read(&mut legacy)?.is_empty(), !separate);

            let (mut incoming, mut tx) = pipe(FRAME_LIMIT)?;
            let mut frames = Frames::new(&incoming)?;
            send(&mut tx, &start)?;
            if !separate {
                send(&mut tx, &stop)?;
            }
            let mut reads = 0;
            let mut state = Responses::default();
            assert!(state.stop(Mode::Normal, sent, t, |end| {
                assert_eq!(
                    end,
                    if reads == 0 {
                        sent + ACK_WAIT
                    } else {
                        t + ACK_WAIT
                    }
                );
                reads += 1;
                if separate && reads == 2 {
                    send(&mut tx, &stop)?;
                }
                frames.observation(&mut incoming, &req(), end)
            })?);
            assert_eq!(reads, 2);
            send(&mut tx, &stop)?;
            assert!(
                state
                    .stop(Mode::Normal, sent, t, |end| frames.observation(
                        &mut incoming,
                        &req(),
                        end
                    ))
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn stop_rejects_wrong_scope_order_and_time() -> Result<()> {
        let t = now()?;
        let req = || Request {
            since: t - 10,
            ..request()
        };
        for wrong in [
            observed(
                Request {
                    hash: "other".into(),
                    ..req()
                },
                Signal::BackendLost,
                t,
            ),
            observed(
                Request {
                    connection: "other".into(),
                    ..req()
                },
                Signal::BackendLost,
                t,
            ),
            observed(
                Request {
                    since: t - 1,
                    ..req()
                },
                Signal::BackendLost,
                t,
            ),
            observed(req(), Signal::Start, t),
            observed(req(), Signal::BackendLost, t - 1),
            observed(req(), Signal::BackendLost, t + WINDOW),
            Reply::Observed(Observation {
                request: req(),
                signal: Signal::BackendLost,
                before: t,
                after: t - 1,
                accepted: true,
            }),
        ] {
            let (mut incoming, mut tx) = pipe(FRAME_LIMIT)?;
            let mut frames = Frames::new(&incoming)?;
            send(&mut tx, &observed(req(), Signal::Start, t))?;
            send(&mut tx, &wrong)?;
            assert!(
                Responses::default()
                    .stop(Mode::Normal, t, t, |end| frames.observation(
                        &mut incoming,
                        &req(),
                        end
                    ))
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn stop_cannot_replace_start_or_turn_a_late_refusal_into_acceptance() -> Result<()> {
        let at = now()?;
        let sent = at - WINDOW;
        let req = || Request {
            since: sent,
            ..request()
        };
        let (mut input, mut tx) = pipe(FRAME_LIMIT)?;
        let mut frames = Frames::new(&input)?;
        let mut read = |end| frames.observation(&mut input, &req(), end);
        send(&mut tx, &observed(req(), Signal::BackendLost, sent))?;
        assert!(
            Responses::default()
                .stop(Mode::Normal, sent, sent, &mut read)
                .is_err()
        );
        for accepted in [true, false] {
            send(&mut tx, &observed(req(), Signal::Start, sent))?;
            send(
                &mut tx,
                &Reply::Observed(Observation {
                    request: req(),
                    signal: Signal::BackendLost,
                    before: at,
                    after: at,
                    accepted,
                }),
            )?;
            let result = Responses::default().stop(Mode::Normal, sent, at, &mut read);
            if accepted {
                assert!(result.is_err());
            } else {
                assert!(!result?);
            }
        }
        Ok(())
    }

    #[test]
    fn incomplete_frames_do_not_block_past_deadline() -> Result<()> {
        let (mut incoming, mut tx) = pipe(FRAME_LIMIT)?;
        let mut frames = Frames::new(&incoming)?;
        let full = "a".repeat(FRAME_LIMIT - 3);
        send(&mut tx, &full)?;
        assert_eq!(frames.next::<String>(&mut incoming, None)?, Some(full));
        tx.write_all(&[b'x'; FRAME_LIMIT])?;
        assert!(
            frames
                .next::<String>(&mut incoming, None)
                .unwrap_err()
                .to_string()
                .contains("too long")
        );
        let (mut incoming, mut tx) = pipe(FRAME_LIMIT)?;
        let mut frames = Frames::new(&incoming)?;
        tx.write_all(b"42")?;
        assert!(
            frames
                .next::<i32>(&mut incoming, Some(now()? + 20_000_000))
                .unwrap_err()
                .to_string()
                .contains("ACK timeout")
        );
        drop(tx);
        assert!(
            frames
                .next::<i32>(&mut incoming, None)
                .unwrap_err()
                .to_string()
                .contains("incomplete")
        );
        Ok(())
    }

    #[test]
    fn exclusive_time_limit_and_ambiguous_interval() {
        for offset in [-1, WINDOW - 1, WINDOW, WINDOW + 1] {
            let mut local = Local {
                bound: request(),
                phase: Phase::Waiting,
            };
            let mut pulses = Vec::new();
            let r = local
                .apply(request(), Signal::Start, &mut pulses, || Ok(12 + offset))
                .unwrap();
            assert_eq!(r.accepted, offset == WINDOW - 1);
            assert_eq!(pulses.starts_with(b"S\n"), r.accepted);
        }
        let mut local = Local {
            bound: request(),
            phase: Phase::Waiting,
        };
        let mut times = [11 + WINDOW, 12 + WINDOW].into_iter();
        let mut pulses = Vec::new();
        assert!(
            local
                .apply(request(), Signal::Start, &mut pulses, || Ok(times
                    .next()
                    .unwrap()))
                .is_err()
        );
        assert!(pulses.starts_with(b"S\n"));
    }

    #[test]
    fn exact_scope_and_one_conditional_stop() {
        for offset in [WINDOW - 1, WINDOW, WINDOW + 1] {
            let mut local = Local {
                bound: request(),
                phase: Phase::Waiting,
            };
            let mut attempt = |r, s, t| {
                local
                    .apply(r, s, &mut Vec::new(), || Ok(t))
                    .unwrap()
                    .accepted
            };
            assert!(!attempt(request(), Signal::BackendLost, 12));
            assert!(!attempt(
                Request {
                    connection: "foreign".into(),
                    ..request()
                },
                Signal::Start,
                12
            ));
            assert!(!attempt(
                Request {
                    hash: "other".into(),
                    ..request()
                },
                Signal::Start,
                12
            ));
            assert!(!attempt(
                Request {
                    since: 11,
                    ..request()
                },
                Signal::Start,
                12
            ));
            assert!(attempt(request(), Signal::Start, 12));
            assert!(!attempt(request(), Signal::Start, 13));
            assert_eq!(
                attempt(request(), Signal::BackendLost, 12 + offset),
                offset < WINDOW
            );
            assert!(!attempt(request(), Signal::BackendLost, 12 + offset));
            assert!(!attempt(request(), Signal::Start, 12 + offset));
        }
    }
}
