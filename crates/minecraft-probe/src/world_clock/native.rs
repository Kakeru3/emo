//! The ticker drains consecutive immutable slots, independent of delivery of
//! play packets. Event order is checked as two interleaving state machines.
use super::*;
use std::os::{fd::AsRawFd, unix::net::UnixDatagram};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Datagram {
    pub at: u64,
    pub pid: i32,
    pub uid: u32,
    pub body: String,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub pid: u32,
    pub n: usize,
    pub ms: u64,
    pub through: usize,
    pub fault: u64,
    pub end: bool,
    pub events: Vec<Event>,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct Event(pub usize, pub u64, pub String, pub Vec<i64>);

pub struct Channel {
    socket: UnixDatagram,
    log: File,
    rejected: PathBuf,
    rows: Vec<Datagram>,
    eof: bool,
}
impl Channel {
    pub fn count(&self) -> usize {
        self.rows.len()
    }
    pub fn open(dir: &Path) -> Result<(Self, UnixDatagram)> {
        let (socket, end) = machine::pair()?;
        let enabled = 1i32;
        // SAFETY: SO_PASSCRED receives a valid int pointer and size.
        ensure!(
            unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_PASSCRED,
                    std::ptr::from_ref(&enabled).cast(),
                    size_of::<i32>() as libc::socklen_t,
                )
            } == 0,
            "credential collection"
        );
        socket.set_nonblocking(true)?;
        Ok((
            Self {
                socket,
                log: File::create_new(dir.join("observer.jsonl"))?,
                rejected: dir.join("observer-rejected.bin"),
                rows: vec![],
                eof: false,
            },
            end,
        ))
    }
    pub fn poll(
        &mut self,
        owner: &Process,
        start: u64,
        prior: Option<&save::Restore>,
        closed: bool,
    ) -> Result<Option<Ledger>> {
        self.drain(owner, start, prior, closed, |_| Ok(()))
    }
    pub fn drain(
        &mut self,
        owner: &Process,
        start: u64,
        prior: Option<&save::Restore>,
        closed: bool,
        mut inspect: impl FnMut(&Ledger) -> Result<()>,
    ) -> Result<Option<Ledger>> {
        let mut live = None;
        while !self.eof {
            let mut buf = [0u8; 4097];
            let mut control = [0usize; 16];
            let mut io = libc::iovec {
                iov_base: buf.as_mut_ptr().cast(),
                iov_len: buf.len(),
            };
            // SAFETY: recvmsg receives live aligned buffers, and control data
            // is inspected only when the kernel reports a complete message.
            let mut h: libc::msghdr = unsafe { std::mem::zeroed() };
            h.msg_iov = &mut io;
            h.msg_iovlen = 1;
            h.msg_control = control.as_mut_ptr().cast();
            h.msg_controllen = size_of_val(&control);
            let n =
                unsafe { libc::recvmsg(self.socket.as_raw_fd(), &mut h, libc::MSG_CMSG_CLOEXEC) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::WouldBlock {
                    break;
                }
                return Err(e.into());
            }
            if n == 0 && h.msg_controllen == 0 {
                self.eof = true;
                break;
            }
            let decode_frame = || -> Result<Datagram> {
                ensure!(
                    (1..=4096).contains(&n)
                        && h.msg_flags & (libc::MSG_CTRUNC | libc::MSG_TRUNC) == 0,
                    "observer datagram bound"
                );
                let cred = unsafe {
                    let c = libc::CMSG_FIRSTHDR(&h);
                    ensure!(
                        !c.is_null()
                            && (*c).cmsg_level == libc::SOL_SOCKET
                            && (*c).cmsg_type == libc::SCM_CREDENTIALS
                            && (*c).cmsg_len
                                == libc::CMSG_LEN(size_of::<libc::ucred>() as u32) as usize
                            && libc::CMSG_NXTHDR(&h, c).is_null(),
                        "observer credential frame"
                    );
                    libc::CMSG_DATA(c).cast::<libc::ucred>().read_unaligned()
                };
                Ok(Datagram {
                    at: millis()?,
                    pid: cred.pid,
                    uid: cred.uid,
                    body: String::from_utf8(buf[..n as usize].to_vec())?,
                })
            };
            let store = || -> Result<Datagram> {
                let d = decode_frame()?;
                let mut bytes = serde_json::to_vec(&d)?;
                bytes.push(b'\n');
                ensure!(
                    self.rows.len() < 4096
                        && self.log.metadata()?.len() + bytes.len() as u64 <= MAX,
                    "observer limit"
                );
                (&self.log).write_all(&bytes)?;
                Ok(d)
            };
            let d = store().inspect_err(|_| {
                if let Ok(mut f) = File::create_new(&self.rejected) {
                    let _ = f.write_all(&buf[..n as usize]);
                }
            })?;
            self.rows.push(d);
            if !closed {
                let ledger = decode(&self.rows, owner, start, prior, false)
                    .wrap_err_with(|| format!("observer.jsonl frame {}", self.rows.len()))?;
                inspect(&ledger)
                    .wrap_err_with(|| format!("observer.jsonl frame {}", self.rows.len()))?;
                live = Some(ledger);
            }
        }
        ensure!(if closed { self.eof } else { !self.eof }, "observer EOF");
        if !closed {
            return Ok(live);
        }
        Ok(Some(decode(&self.rows, owner, start, prior, closed)?))
    }
}

pub const RATE: i64 = 20f32.to_bits() as i64;
const WIDTH: i64 = 50_000_000;
#[derive(Debug, Clone, Serialize)]
pub struct Send {
    pub event: usize,
    pub ms: u64,
    pub generated: Option<(usize, u64)>,
    pub age: u64,
    pub personal: bool,
    pub day: u64,
}
#[derive(Debug, Default)]
pub struct Ledger {
    pub first: i64,
    pub age: i64,
    pub width: i64,
    pub opened: u64,
    pub stopped: u64,
    pub closed: u64,
    pub accepts: Vec<(u64, i64)>,
    pub join: u64,
    pub spawn_age: i64,
    pub spawn_at: u64,
    pub leave: u64,
    pub peer: [i64; 4],
    pub generations: Vec<(usize, u64)>,
    pub sends: Vec<Send>,
    pub ticks: i64,
}
pub fn decode(
    rows: &[Datagram],
    owner: &Process,
    start: u64,
    prior: Option<&save::Restore>,
    complete: bool,
) -> Result<Ledger> {
    frames(rows, owner, start, prior, Some(complete))
}

/// For diagnostics only. Stop and close may have arrived without the
/// separate seal. This path never confers a usable clock interval.
pub fn partial(
    rows: &[Datagram],
    owner: &Process,
    start: u64,
    prior: Option<&save::Restore>,
) -> Result<Ledger> {
    frames(rows, owner, start, prior, None)
}
fn frames(
    rows: &[Datagram],
    owner: &Process,
    start: u64,
    prior: Option<&save::Restore>,
    complete: Option<bool>,
) -> Result<Ledger> {
    ensure!(
        !rows.is_empty() && rows.len() <= 4096,
        "empty or excessive observer stream"
    );
    let mut events = vec![];
    let mut last = (start, start);
    let mut ended = false;
    for (i, d) in rows.iter().enumerate() {
        ensure!(
            !ended
                && d.pid > 1
                && d.pid as u32 == owner.pid
                && d.uid == owner.uid
                && d.body.len() <= 4096,
            "observer sender or appended data"
        );
        let frame: Frame = unique::decode(d.body.as_bytes())?;
        ensure!(
            frame.n == i + 1
                && frame.pid == owner.pid
                && frame.fault == 0
                && last.0 <= frame.ms
                && frame.ms <= d.at
                && last.1 <= d.at
                && frame.end == frame.events.is_empty()
                && frame.through == events.len() + frame.events.len(),
            "observer transport order, fault or count"
        );
        ended = frame.end;
        last = (frame.ms, d.at);
        for event in frame.events {
            ensure!(
                event.0 == events.len() + 1 && (start..=frame.ms).contains(&event.1),
                "observer event order"
            );
            events.push(event);
        }
    }
    ensure!(
        complete.is_none_or(|expected| expected == ended),
        "missing or early seal"
    );
    ledger(events, start, prior, ended, complete == Some(false))
}

fn ledger(
    events: Vec<Event>,
    start: u64,
    prior: Option<&save::Restore>,
    complete: bool,
    running: bool,
) -> Result<Ledger> {
    let mut out = Ledger::default();
    let resumed = prior.is_some();
    let mut init = Vec::new();
    if let Some(save) = prior {
        init.push(("level", save.level.to_vec()));
        init.push((
            "loaded",
            vec![SEED >> 32, SEED as u32 as i64, 8, 200, 8, save.last_played],
        ));
    } else {
        init.push(("new", vec![]));
    }
    init.push(("rate", vec![RATE, RATE, WIDTH]));
    init.push(("forced", vec![resumed as i64, resumed as i64]));
    let mut stream = events.into_iter();
    let mut tick_ms = start;
    for (tag, expected) in init {
        let Event(_, at, kind, v) = stream
            .next()
            .ok_or_else(|| eyre!("missing startup {tag}"))?;
        ensure!(
            at >= tick_ms && kind == tag && v == expected,
            "world initialization {tag}"
        );
        tick_ms = at;
    }
    let Event(_, at, kind, v) = stream.next().ok_or_else(|| eyre!("missing world"))?;
    ensure!(
        kind == "world" && at >= tick_ms && v.len() == 1 && v[0] > 0,
        "overworld allocation"
    );
    let world = v[0];
    let Event(_, ts, kind, v) = stream.next().ok_or_else(|| eyre!("missing open"))?;
    ensure!(
        ts >= at && kind == "open" && v == [0, RATE, WIDTH],
        "initial count, TPS or width"
    );
    out.width = v[2];
    out.opened = ts;
    tick_ms = ts;
    let mut phase = "start";
    let mut person = if resumed { "dimension" } else { "body" };
    let mut player_ms = ts;
    let mut sent = false;
    let mut generated = None;
    let mut stop = false;
    for Event(n, at, kind, v) in stream {
        let k = kind.as_str();
        let t = out.ticks;
        ensure!(phase != "end", "event after ticker closure");
        if k == "stop" {
            ensure!(
                phase == "start"
                    && person == "left"
                    && at >= tick_ms
                    && t > 0
                    && (v == [t, 1, 1] || v == [t, 2, 1]),
                "early or abnormal stop"
            );
            phase = "closed";
            stop = true;
            tick_ms = at;
            out.stopped = at;
        } else if k == phase {
            ensure!(at >= tick_ms, "tick time regression");
            tick_ms = at;
            phase = match k {
                "start" => {
                    ensure!(
                        t < 8192 && v == [t, out.width, RATE, 0, 0, 0, 1],
                        "tick number, width or rate"
                    );
                    sent = false;
                    generated = None;
                    if (t + 1) % 20 == 0 { "period" } else { "age" }
                }
                "period" => {
                    ensure!(v == [world, t, t], "period origin");
                    "generated"
                }
                "generated" => {
                    ensure!(v == [t, 0], "period synthesis");
                    generated = Some((n, at));
                    out.generations.push((n, at));
                    "age"
                }
                "age" => {
                    ensure!(v == [world, t, t + 1], "overworld age or writer");
                    if t == 0 {
                        out.first = v[1];
                    }
                    out.age = v[2];
                    "count"
                }
                "count" => {
                    ensure!(v == [t], "tick increment");
                    "done"
                }
                "done" => {
                    ensure!(v == [t, t + 1], "incomplete tick");
                    out.ticks = v[1];
                    "start"
                }
                "closed" => {
                    ensure!(stop && v == [t] && out.age == t, "ticker terminal count");
                    out.closed = at;
                    "end"
                }
                _ => bail!("unexpected ticker state"),
            };
        } else if k == "accept" {
            ensure!(
                out.accepts.len() < 2
                    && at >= player_ms
                    && v.len() == 2
                    && v[0] == out.accepts.len() as i64
                    && (1..=65535).contains(&v[1]),
                "unregistered Java accept"
            );
            out.accepts.push((at, v[1]));
            player_ms = at;
        } else if k == "send" || k == "personal" {
            let personal = k == "personal";
            ensure!(
                matches!(person, "spawn" | "personal" | "leave")
                    && at >= out.join
                    && v.len() == 10
                    && v[..4] == out.peer,
                "SetTime actor"
            );
            if personal {
                ensure!(
                    person == "personal"
                        && at >= player_ms
                        && (out.spawn_age..=out.age).contains(&v[4])
                        && (0..=SAFE as i64).contains(&v[7])
                        && v[5..] == [1, 0, v[7], 0, 1f32.to_bits() as i64],
                    "individual SetTime"
                );
                person = "leave";
                player_ms = at;
            } else {
                ensure!(
                    phase == "age"
                        && at >= tick_ms
                        && (t + 1) % 20 == 0
                        && !sent
                        && v[4..] == [t, 0, 0, 0, 0, 0],
                    "periodic SetTime"
                );
                sent = true;
                tick_ms = at;
            }
            out.sends.push(Send {
                event: n,
                ms: at,
                generated: if personal { None } else { generated },
                age: v[4] as u64,
                personal,
                day: v[7] as u64,
            });
        } else {
            ensure!(
                out.accepts.len() == 2 && k == person && at >= player_ms && !stop,
                "unexpected native event {n} {k}, expected {phase} or {person}"
            );
            player_ms = at;
            person = match k {
                "dimension" => {
                    ensure!(v == [1], "dimension fallback");
                    "body"
                }
                "body" => {
                    ensure!(v == prior.map_or([0; 5], |s| s.player), "player file open");
                    "selected"
                }
                "selected" => {
                    ensure!(v == [world, resumed as i64], "player fallback");
                    if resumed { "read_nbt" } else { "join" }
                }
                "read_nbt" => {
                    ensure!(v == [17, 400, 17, 1], "restored position");
                    "join"
                }
                "join" | "leave" => {
                    ensure!(
                        v.len() == 10
                            && v[0] == 1
                            && out.accepts[1].1 == v[1]
                            && (1..=65535).contains(&v[1])
                            && v[3] > 0
                            && v[4..8] == words().map(|word| word as u32 as i64)
                            && v[8..] == [1, 1],
                        "native UUID or permissions"
                    );
                    if k == "join" {
                        out.peer.copy_from_slice(&v[..4]);
                        out.join = at;
                        "spawn"
                    } else {
                        ensure!(v[..4] == out.peer, "leave endpoint");
                        out.leave = at;
                        "left"
                    }
                }
                "spawn" => {
                    ensure!(v == [resumed as i64, 1], "spawn fallback");
                    out.spawn_age = out.age;
                    out.spawn_at = at;
                    "personal"
                }
                _ => bail!("invalid player phase"),
            };
        }
    }
    if complete {
        ensure!(
            phase == "end" && person == "left",
            "ticker closure or disconnect missing"
        );
    } else if running {
        ensure!(!stop, "premature stop");
    }
    Ok(out)
}
