//! 子は各原文を役割専用の書込専用 memfd に追記する。親の保存スレッドが
//! 実行中と子の回収後に読み出す。ECS や投入許可の処理ではディスクを待たない。
use super::*;
use std::{
    os::{fd::FromRawFd, unix::fs::FileExt},
    sync::{Mutex, OnceLock, mpsc},
    thread::JoinHandle,
};

pub const FD: i32 = 189;
pub struct Recording {
    stop: mpsc::Sender<()>,
    writer: Option<JoinHandle<Result<()>>>,
}
impl Recording {
    pub fn start(path: &Path) -> Result<(File, Self)> {
        Self::spawn(File::create_new(path)?)
    }
    fn spawn(mut file: File) -> Result<(File, Self)> {
        let fd = unsafe { libc::memfd_create(c"transfer-progress".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let source = unsafe { File::from_raw_fd(fd) };
        let sink = File::options().append(true).open(machine::image(&source))?;
        let (stop, rx) = mpsc::channel();
        let writer = std::thread::Builder::new()
            .name("transfer-evidence".into())
            .spawn(move || {
                let mut offset = 0;
                let mut buffer = vec![0; 65536];
                loop {
                    let done = !matches!(
                        rx.recv_timeout(Duration::from_millis(50)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    );
                    loop {
                        let n = source.read_at(&mut buffer, offset)?;
                        if n == 0 {
                            break;
                        }
                        offset = until(offset, n as u64)?;
                        ensure!(offset <= MAX, "partial journal size");
                        file.write_all(&buffer[..n])?;
                    }
                    if done {
                        file.sync_all()?;
                        return Ok(());
                    }
                }
            })?;
        Ok((
            sink,
            Self {
                stop,
                writer: Some(writer),
            },
        ))
    }
    pub fn finish(&mut self) -> Result<()> {
        if let Some(handle) = self.writer.take() {
            let _ = self.stop.send(());
            handle
                .join()
                .map_err(|_| eyre!("journal thread failed"))??;
        }
        Ok(())
    }
}
impl Drop for Recording {
    fn drop(&mut self) {
        if let Err(e) = self.finish() {
            eprintln!("partial journal failed {e:#}");
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Line {
    seq: u64,
    at: u64,
    kind: String,
    body: String,
}
struct Endpoint {
    file: File,
    bytes: u64,
    rows: u64,
    hash: Sha256,
}
impl Endpoint {
    fn new(file: File, id: (u64, u64)) -> Result<Self> {
        let m = file.metadata()?;
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        ensure!(
            flags >= 0
                && flags & libc::O_ACCMODE == libc::O_WRONLY
                && flags & libc::O_APPEND != 0
                && m.uid() == unsafe { libc::geteuid() }
                && m.len() == 0
                && m.is_file()
                && (m.dev(), m.ino()) == id,
            "partial journal descriptor"
        );
        Ok(Self {
            file,
            bytes: 0,
            rows: 0,
            hash: Sha256::new(),
        })
    }
    fn push(&mut self, kind: &str, body: String) -> Result<()> {
        self.rows += 1;
        let mut row = serde_json::to_vec(&Line {
            seq: self.rows,
            at: now()?,
            kind: kind.to_owned(),
            body,
        })?;
        row.push(b'\n');
        self.bytes = until(self.bytes, row.len() as u64)?;
        ensure!(self.bytes <= MAX, "participant journal exhausted");
        self.file.write_all(&row)?;
        self.hash.update(&row);
        Ok(())
    }
    fn digest(&self) -> String {
        self.hash
            .clone()
            .finalize()
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    }
}

static OUTPUT: OnceLock<Mutex<Endpoint>> = OnceLock::new();
pub fn open(a: &Admit) -> Result<()> {
    ensure!(
        unsafe { libc::fcntl(FD, libc::F_GETFD) } >= 0,
        "missing recording endpoint"
    );
    let file = unsafe { File::from_raw_fd(FD) };
    let mut out = Endpoint::new(file, a.me.recording)?;
    out.push("participant", encode(&a.me)?)?;
    OUTPUT
        .set(Mutex::new(out))
        .map_err(|_| eyre!("duplicate journal"))?;
    Ok(())
}
pub fn append(kind: &str, value: &impl Serialize) -> Result<()> {
    // 監督自身と非接続の関数単体検査では子の記録先を持たない。
    if let Some(out) = OUTPUT.get() {
        out.lock()
            .map_err(|_| eyre!("journal mutex"))?
            .push(kind, encode(value)?)?;
    }
    Ok(())
}
pub fn digest_so_far() -> Result<String> {
    match OUTPUT.get() {
        Some(out) => Ok(out.lock().map_err(|_| eyre!("journal mutex"))?.digest()),
        None => Ok(hash(&[])),
    }
}

fn read_rows(bytes: &[u8], expected: &str, first: u64, last: u64) -> Result<Vec<Line>> {
    ensure!(
        hash(bytes) == expected && !bytes.is_empty() && bytes.last() == Some(&b'\n'),
        "incomplete participant journal"
    );
    let mut prior = first;
    let mut lines = vec![];
    for (i, row) in bytes[..bytes.len() - 1].split(|&b| b == b'\n').enumerate() {
        let entry = decode::<Line>(row)?;
        ensure!(
            entry.seq == i as u64 + 1 && entry.at >= prior && entry.at <= last,
            "journal chronology"
        );
        prior = entry.at;
        lines.push(entry);
    }
    Ok(lines)
}

// 各端点は書込みを閉じてから相手の EOF を読む。双方の区間には少なくとも
// 一つの共通時点が必要。終了する順や、どちらが先に閉じたかは固定しない。
#[derive(Default)]
pub(super) struct Ends {
    actual: BTreeMap<(Role, Link), Drain>,
    points: [BTreeMap<(Role, Link), Drain>; 2],
}
impl Ends {
    pub fn participant<T: Record>(
        &mut self,
        session: &run::Session,
        role: Role,
        saved: &Recorded<T>,
        bytes: &[u8],
        controls: bool,
    ) -> Result<()> {
        let rows = verify(session, role, saved, bytes)?;
        for d in &saved.drains {
            ensure!(
                self.actual.insert((role, d.link), d.clone()).is_none(),
                "duplicate drain"
            );
        }
        if controls {
            let case = Case {
                session,
                role,
                saved,
                rows: &rows,
            };
            if !session.fresh || role.game() {
                T::controls(&case)?;
            }
            if !saved.drains.is_empty() {
                for (i, table) in self.points.iter_mut().enumerate() {
                    for d in case.point(i == 1)? {
                        table.insert((role, d.link), d);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn check(&self, fresh: bool, controls: bool) -> Result<()> {
        use Role::*;
        for (link, a, b) in [
            (Link::Own, Gateway, Coordinator),
            (Link::Control, Gateway, Coordinator),
            (Link::In, Gateway, Relay),
            (Link::Out, Relay, Coordinator),
        ] {
            if fresh && link != Link::Own {
                continue;
            }
            let get = |role| {
                self.actual
                    .get(&(role, link))
                    .ok_or_else(|| eyre!("missing drain"))
            };
            let pair = [get(a)?.clone(), get(b)?.clone()];
            overlap(&pair)?;
            if controls {
                // 各子の再封印単独照合は通ったが、組み合わせると両立しない例。
                let i = usize::from(pair[0].begin == pair[1].end);
                let point = |k: usize, role| {
                    self.points[k]
                        .get(&(role, link))
                        .cloned()
                        .ok_or_else(|| eyre!("missing shutdown control"))
                };
                let mut bad = [point(i, a)?, point(1 - i, b)?];
                if bad[0].begin == bad[1].begin {
                    // 全端点が同時なら区間を縮めても反例にならない。区間比較だけを独立に検査する。
                    bad[1].begin = until(bad[0].end, 1)?;
                    bad[1].end = bad[1].begin;
                }
                let raw = encode(&bad)?;
                let digest = hash(raw.as_bytes());
                let copy = run::seal(raw.as_bytes(), &digest)?;
                rejection(
                    "disjoint_shutdown",
                    &digest,
                    "disjoint shutdown",
                    overlap(&copy),
                )?;
            }
        }
        Ok(())
    }
}
fn overlap([a, b]: &[Drain; 2]) -> Result<()> {
    ensure!(a.begin <= b.end && b.begin <= a.end, "disjoint shutdown");
    Ok(())
}

impl Line {
    fn expect(&self, kind: &str, value: &impl Serialize, completed: u64) -> Result<()> {
        ensure!(
            self.kind == kind && self.body == encode(value)?,
            "journal order or body: expected {kind}"
        );
        ensure!(self.at >= completed, "journal before completion: {kind}");
        Ok(())
    }
}

// 子の同期処理を原列のまま進める。受信・維持 packet と結果発行は ECS 側で
// 別に照合する。Q は排他区間内で双方が共有する。時刻が同じ場合も行順は必要。
pub(super) struct Steps<'a> {
    main: std::vec::IntoIter<&'a Line>,
    ecs: Vec<&'a Line>,
    at: u64,
    seq: u64,
    signals: std::slice::Iter<'a, SignalAt>,
    drains: &'a [Drain],
    role: Role,
    fresh: bool,
}
impl<'a> Steps<'a> {
    fn advance(&mut self, at: u64, name: &str) -> Result<()> {
        ensure!(self.at <= at, "journal operation reversed: {name}");
        self.at = at;
        Ok(())
    }
    fn event(&mut self, kind: &str, value: &impl Serialize, completed: u64) -> Result<()> {
        let line = self
            .main
            .next()
            .ok_or_else(|| eyre!("missing journal {kind}"))?;
        line.expect(kind, value, completed)?;
        self.seq = line.seq;
        self.advance(line.at, kind)
    }
    fn signal(&mut self, signal: Signal) -> Result<()> {
        let parent = self
            .signals
            .next()
            .ok_or_else(|| eyre!("missing parent signal"))?;
        ensure!(parent.event == signal, "unexpected parent signal");
        // 親の命令は送信前、子の応答は受信後の親時刻。子の応答行は送信後に
        // 記録するので、親が先に受信を記録してもよい。
        let lower = if matches!(
            signal,
            Signal::Join
                | Signal::Inspect
                | Signal::Begin
                | Signal::Observe
                | Signal::Seal
                | Signal::Leave
        ) {
            parent.at
        } else {
            ensure!(
                self.at <= parent.at,
                "parent response before child operation"
            );
            self.at
        };
        self.event("signal", &signal, lower)
    }
    fn wire(&mut self, all: &[Wire], kind: Link, n: usize) -> Result<()> {
        let w = all
            .iter()
            .filter(|w| w.link == kind)
            .nth(n)
            .ok_or_else(|| eyre!("missing journal wire"))?;
        self.advance(w.begin, wire(kind))?;
        ensure!(w.begin <= w.end, "reversed wire");
        self.event(wire(kind), w, w.end)
    }
    fn finish(&mut self, kind: Link) -> Result<()> {
        let d = self
            .drains
            .iter()
            .find(|d| d.link == kind)
            .ok_or_else(|| eyre!("missing drain"))?;
        self.advance(d.begin, drain(kind))?;
        self.event(drain(kind), d, d.end)
    }
    fn commit(&mut self, c: &database::Coordinator, i: usize) -> Result<()> {
        let applied = c.applied.get(i).ok_or_else(|| eyre!("missing commit"))?;
        for input in &applied.inputs {
            self.advance(input.started, "input")?;
            self.advance(input.ack, "adopted")?;
        }
        self.advance(applied.begin, "commit")?;
        self.advance(applied.end, "committed")
    }
}

pub(super) trait Record: Serialize + DeserializeOwned + Clone {
    fn wires(&self) -> Vec<&Wire>;
    fn game(&self) -> Option<&GameLog> {
        None
    }
    fn follow(&self, p: &mut Steps<'_>) -> Result<()>;
    fn controls(_case: &Case<'_, Self>) -> Result<()> {
        Ok(())
    }
}
impl Record for database::Coordinator {
    fn wires(&self) -> Vec<&Wire> {
        self.wires.iter().collect()
    }
    fn follow(&self, p: &mut Steps<'_>) -> Result<()> {
        use Link::*;
        let wires = &self.wires;
        p.signal(Signal::Begin)?;
        p.advance(self.acquired, "acquired")?;
        if p.fresh {
            p.wire(wires, Own, 0)?;
        } else {
            p.wire(wires, Out, 0)?;
            p.wire(wires, Own, 0)?;
            p.commit(self, 0)?;
            p.wire(wires, Control, 0)?;
            p.wire(wires, Control, 1)?;
            p.advance(
                self.closed.ok_or_else(|| eyre!("unclosed guard"))?,
                "guard close",
            )?;
            p.finish(Control)?;
            let resolution = self
                .resolution
                .as_ref()
                .ok_or_else(|| eyre!("missing resolution"))?;
            let received = resolution.reply.is_some();
            if received {
                p.wire(wires, Out, 1)?;
            }
            p.advance(resolution.cut.observed, "cut")?;
            p.wire(wires, Out, 1 + usize::from(received))?;
            p.finish(Out)?;
            p.wire(wires, Own, 1)?;
        }
        p.finish(Own)?;
        p.commit(self, usize::from(!p.fresh))?;
        p.signal(Signal::Complete)?;
        p.signal(Signal::Leave)
    }
    fn controls(case: &Case<'_, Self>) -> Result<()> {
        coordinator_cases(case)
    }
}
impl Record for RelayLog {
    fn wires(&self) -> Vec<&Wire> {
        self.input.iter().chain(&self.output).collect()
    }
    fn follow(&self, p: &mut Steps<'_>) -> Result<()> {
        use Link::*;
        p.signal(Signal::Begin)?;
        p.wire(&self.input, In, 0)?;
        p.wire(&self.output, Out, 0)?;
        p.wire(&self.input, In, 1)?;
        p.advance(self.disposition, "disposition")?;
        let forwarded = self.discarded.is_none();
        if forwarded {
            p.wire(&self.output, Out, 1)?;
        }
        p.wire(&self.input, In, 2)?;
        p.wire(&self.output, Out, 1 + usize::from(forwarded))?;
        p.finish(In)?;
        p.finish(Out)?;
        p.signal(Signal::Complete)?;
        p.signal(Signal::Leave)
    }
    fn controls(case: &Case<'_, Self>) -> Result<()> {
        relay_cases(case)
    }
}
// 同じ World を排他している間の既知の両端。未記録の解放時刻は補わない。
struct Operation {
    begin: u64,
    end: u64,
    first: u64,
    last: u64,
    high: u64,
    receive: bool,
}
#[derive(Default)]
struct WorldOrder {
    ops: Vec<Operation>,
    cut: usize,
    after_selection: usize,
}
impl WorldOrder {
    // 標本にも、専用の行を持たない World 取得にも、同じ切れ目を使う。
    // 窓の両端は同期処理の順。前後の ECS 区間と交わらない点を置ければよい。
    // 最初の候補なら後続の取得の選択肢を減らさず、同じ切れ目も再利用できる。
    fn place(
        &mut self,
        p: &Steps<'_>,
        span: std::ops::RangeInclusive<u64>,
        reason: &'static str,
        fits: impl Fn(Option<&Operation>, Option<&Operation>) -> bool,
    ) -> Result<()> {
        let next = p.main.as_slice().first();
        ensure!(!span.is_empty(), "{reason}");
        self.cut = (self.cut..=self.ops.len())
            .find(|&i| {
                let (before, after) = self.ops.split_at(i);
                let (prior, following) = (before.last(), after.first());
                prior.is_none_or(|o| o.end <= *span.end() && next.is_none_or(|r| o.last < r.seq))
                    && following.is_none_or(|o| p.seq < o.first && *span.start() <= o.begin)
                    && fits(prior, following)
            })
            .ok_or_else(|| eyre!(reason))?;
        Ok(())
    }
    fn window(&mut self, p: &Steps<'_>, end: u64, reason: &'static str) -> Result<()> {
        self.place(p, p.at..=end, reason, |_, _| true)
    }
    fn prepare_client(&mut self, p: &Steps<'_>, at: u64) -> Result<()> {
        let latest = at
            .checked_sub(350 * MS)
            .filter(|u| p.at <= *u)
            .ok_or_else(|| eyre!("World preparation wait"))?;
        if !p.fresh {
            // 初回だけ、選択と向きの順に別の write を取得してから待機する。
            // SetCarriedItem の送出処理はこの取得の時刻を示さない。
            self.window(p, latest, "World hotbar preparation")?;
            self.window(p, latest, "World direction preparation")?;
        }
        Ok(())
    }
    fn exit_client(&mut self, p: &mut Steps<'_>, end: &events::Finish) -> Result<()> {
        self.window(p, end.requested, "World connection read")?;
        p.advance(end.requested, "disconnect")?;
        self.window(p, end.disconnected, "World disconnect write")?;
        // 固定 Azalea の Update は client の LocalSet の poll 中に完了する。
        // drive が同じスレッドで採時する二点は、その受信処理の内部には置けない。
        // 送信の観測一般にはこの制約を課さない。
        for op in self.ops.iter().filter(|o| o.receive) {
            ensure!(
                !(op.begin < end.requested && end.requested < op.end),
                "LocalSet receive across request"
            );
            ensure!(
                !(op.begin < end.disconnected && end.disconnected < op.end),
                "LocalSet receive across disconnect"
            );
        }
        Ok(())
    }
    fn sample(&mut self, p: &mut Steps<'_>, obs: &Observation, enqueue: bool) -> Result<()> {
        let next = p
            .main
            .as_slice()
            .first()
            .ok_or_else(|| eyre!("incomplete sample journal"))?;
        if enqueue {
            ensure!(
                next.kind == "action",
                "journal order or body: expected action"
            );
        }
        let reason = if enqueue {
            "World before Q"
        } else {
            "World sample boundary"
        };
        self.place(p, obs.at..=obs.at, reason, |before, after| {
            before.map_or(0, |o| o.high) == obs.high
                && (!enqueue || after.is_some_and(|o| o.first == next.seq))
        })?;
        p.advance(obs.at, "sample")
    }
    fn prepared(&mut self, p: &mut Steps<'_>, obs: &Observation) -> Result<()> {
        self.sample(p, obs, false)?;
        // 標本とフラグ設定は別の World 取得。最後の選択が標本に続くなら、
        // その処理直後がフラグを設定できる最初の切れ目。時刻自体は未記録。
        if self.cut < self.after_selection {
            self.cut = self.after_selection;
            let selection = &self.ops[self.cut - 1];
            ensure!(
                p.main
                    .as_slice()
                    .first()
                    .is_some_and(|r| selection.last < r.seq)
                    && p.signals
                        .as_slice()
                        .first()
                        .is_some_and(|r| selection.end <= r.at),
                "World selection after Ready"
            );
            p.advance(selection.end, "prepared flag boundary")?;
        }
        p.signal(Signal::Ready)
    }
    fn close(&mut self, p: &Steps<'_>, ack: &memory::Closed, q: &events::Tx) -> Result<()> {
        let action = self
            .ops
            .get(self.cut)
            .ok_or_else(|| eyre!("missing World action"))?;
        ensure!(
            action.first == p.seq && action.high == q.high && ack.high == q.high && ack.q == q.at,
            "World admission boundary"
        );
        self.cut += 1;
        ensure!(
            self.ops
                .get(self.cut)
                .is_none_or(|o| ack.finished <= o.begin),
            "World before ACK prepared"
        );
        Ok(())
    }
}
impl Steps<'_> {
    fn ecs(&self, log: &GameLog) -> Result<WorldOrder> {
        let mut order = WorldOrder::default();
        let mut received = 0;
        let mut at = self.at;
        let mut maintenance = log.maintenance.iter();
        let mut actions = log.tx.iter();
        let mut emitted = false;
        let mut issuing = false;
        for line in &self.ecs {
            ensure!(line.seq > self.seq, "ECS journal before Join");
            let current = received as u64;
            ensure!(
                !issuing || line.kind == wire(Link::In),
                "result outside take handling"
            );
            let start = match line.kind.as_str() {
                "rx" => {
                    let rx = log.rx.get(received).ok_or_else(|| eyre!("extra rx line"))?;
                    line.expect("rx", rx, rx.at)?;
                    ensure!(rx.seq == current + 1, "journal receive sequence");
                    received += 1;
                    issuing = log
                        .response
                        .as_ref()
                        .is_some_and(|e| e.trigger.seq == rx.seq);
                    rx.at
                }
                "action" | "maintenance" => {
                    let tx = if line.kind == "action" {
                        actions.next()
                    } else {
                        maintenance.next()
                    }
                    .ok_or_else(|| eyre!("extra tx line"))?;
                    line.expect(&line.kind, tx, tx.at)?;
                    ensure!(tx.high == current, "journal transmit boundary");
                    if line.kind == "maintenance"
                        && let events::Outgoing::SetCarriedItem(slot) = tx.packet.outgoing()?
                    {
                        ensure!(slot.slot == 0, "World selection other slot");
                        order.after_selection = order.ops.len() + 1;
                    }
                    tx.at
                }
                "ingress" => {
                    let e = log
                        .response
                        .as_ref()
                        .ok_or_else(|| eyre!("unknown result"))?;
                    ensure!(issuing && !emitted, "result outside take handling");
                    line.expect(wire(Link::In), &e.result, e.result.end)?;
                    let reply: Response = e.result.value()?;
                    ensure!(
                        reply.issued >= at
                            && reply.issued <= e.result.begin
                            && log.deliveries.iter().filter(|w| w.link == Link::In).nth(1)
                                == Some(&e.result),
                        "result before take journal or on another wire"
                    );
                    emitted = true;
                    issuing = false;
                    e.result.begin
                }
                _ => bail!("unexpected ECS journal entry"),
            };
            ensure!(at <= start, "journal ECS operation reversed");
            at = line.at;
            if line.kind == wire(Link::In) {
                // 回収の受信と結果送信の間には標本を置けない。
                let take = order
                    .ops
                    .last_mut()
                    .ok_or_else(|| eyre!("missing World take"))?;
                take.end = line.at;
                take.last = line.seq;
            } else {
                order.ops.push(Operation {
                    begin: start,
                    end: line.at,
                    first: line.seq,
                    last: line.seq,
                    high: received as u64,
                    receive: line.kind == "rx",
                });
            }
        }
        ensure!(
            received == log.rx.len()
                && actions.next().is_none()
                && maintenance.next().is_none()
                && emitted == log.response.is_some()
                && !issuing,
            "missing ECS journal entry"
        );
        Ok(order)
    }
}

impl Record for GameLog {
    fn game(&self) -> Option<&GameLog> {
        Some(self)
    }
    fn wires(&self) -> Vec<&Wire> {
        self.deliveries.iter().collect()
    }
    fn follow(&self, p: &mut Steps<'_>) -> Result<()> {
        use Link::*;
        use Signal::*;
        p.signal(Join)?;
        let mut world = p.ecs(self)?;
        p.signal(Joined)?;
        p.signal(Inspect)?;
        if self.source == Mode::Physical {
            world.prepare_client(p, self.prepared.at)?;
        }
        world.prepared(p, &self.prepared)?;
        p.signal(Begin)?;
        world.sample(p, &self.pre, false)?;
        let wires = &self.deliveries;
        if p.role == Role::Gateway {
            if p.fresh {
                p.wire(wires, Own, 0)?;
            } else {
                p.wire(wires, In, 0)?;
                p.wire(wires, Own, 0)?;
                p.wire(wires, Control, 0)?;
                world.sample(
                    p,
                    self.enqueue
                        .as_ref()
                        .ok_or_else(|| eyre!("missing enqueue"))?,
                    true,
                )?;
                let [q] = self.tx.as_slice() else {
                    bail!("journal action count")
                };
                p.advance(q.at, "enqueue")?;
                p.event("action", q, q.at)?;
                let ack: memory::Closed = wires
                    .iter()
                    .find(|w| w.link == Control && w.send)
                    .ok_or_else(|| eyre!("missing closure ACK"))?
                    .value()?;
                p.advance(ack.finished, "ACK preparation")?;
                world.close(p, &ack, q)?;
                p.wire(wires, Control, 1)?;
                p.finish(Control)?;
                p.signal(Enqueued)?;
                if self.source == Mode::Physical {
                    let after = wires
                        .iter()
                        .filter(|w| w.link == In)
                        .nth(2)
                        .ok_or_else(|| eyre!("missing After"))?;
                    world.window(p, after.begin, "World result wait")?;
                }
                p.wire(wires, In, 2)?;
                p.finish(In)?;
            }
        } else if !p.fresh {
            p.signal(Ready)?;
            p.signal(Observe)?;
            p.signal(Inspect)?;
        }
        world.sample(p, &self.post, false)?;
        if p.role == Role::Gateway {
            if !p.fresh {
                p.wire(wires, Own, 1)?;
            }
            p.finish(Own)?;
        }
        p.signal(Complete)?;
        p.signal(Seal)?;
        world.sample(p, &self.final_sample, false)?;
        p.signal(Sealed)?;
        p.signal(Leave)?;
        if self.source == Mode::Physical {
            let end = self
                .finish
                .as_ref()
                .ok_or_else(|| eyre!("incomplete physical exit"))?;
            world.exit_client(p, end)?;
            ensure!(
                end.disconnected <= end.stopped
                    && p.ecs.last().is_none_or(|line| line.at <= end.stopped),
                "journal after ECS shutdown"
            );
        }
        Ok(())
    }
    fn controls(case: &Case<'_, Self>) -> Result<()> {
        feed_cases(case)?;
        if !case.session.fresh {
            gateway_cases(case)?;
        }
        Ok(())
    }
}

fn validate<T: Record>(
    session: &run::Session,
    role: Role,
    saved: &Recorded<T>,
    rows: &[Line],
) -> Result<()> {
    let owner = session.worker(role)?;
    let wires = saved.record.wires();
    let links = role.links(session.fresh);
    ensure!(links.len() == saved.drains.len(), "drain count");
    ensure!(
        wires.iter().all(|w| links.contains(&w.link))
            && links
                .iter()
                .all(|&link| wires.iter().filter(|w| w.link == link).count()
                    == rows.iter().filter(|r| r.kind == wire(link)).count()),
        "journal wire count"
    );
    for (link, d) in links.into_iter().zip(&saved.drains) {
        ensure!(
            d.link == link
                && owner.id.links.get(&link) == Some(&d.inode)
                && d.begin <= d.end
                && d.end < until(d.begin, 3 * SECONDS)?
                && d.end <= owner.time(Signal::Complete)?
                && wires
                    .iter()
                    .filter(|w| w.link == link)
                    .all(|w| w.end <= d.begin),
            "unclean endpoint shutdown"
        );
    }
    let mut main = vec![];
    let mut ecs = vec![];
    let mut ingress = 0;
    for line in rows {
        if role.game() {
            match line.kind.as_str() {
                "rx" | "maintenance" => {
                    ecs.push(line);
                    continue;
                }
                "action" => ecs.push(line),
                "ingress" => {
                    ingress += 1;
                    if ingress == 2 {
                        ecs.push(line);
                        continue;
                    }
                }
                _ => {}
            }
        }
        main.push(line);
    }
    let mut p = Steps {
        main: main.into_iter(),
        ecs,
        at: session.authorized,
        seq: 0,
        signals: owner.signals.iter(),
        drains: &saved.drains,
        role,
        fresh: session.fresh,
    };
    p.event("participant", &owner.id, owner.id.launched)?;
    p.signal(Signal::Authorized)?;
    saved.record.follow(&mut p)?;
    ensure!(
        p.main.next().is_none() && p.signals.next().is_none(),
        "extra journal entry"
    );
    Ok(())
}

fn signal_position(rows: &[Line], event: Signal, n: usize) -> Result<usize> {
    let raw = encode(&event)?;
    rows.iter()
        .enumerate()
        .filter(|(_, line)| line.kind == "signal" && line.body == raw)
        .nth(n)
        .map(|(i, _)| i)
        .ok_or_else(|| eyre!("missing feed signal"))
}

// 合成は同期的に feed する。実機の LocalSet にこの呼出し順を課さない。
fn synthetic_feeds(session: &run::Session, role: Role, log: &GameLog, rows: &[Line]) -> Result<()> {
    use Signal::*;
    let actor = role == Role::Gateway;
    let initial = events::synthetic_pre(actor, session.fresh).len();
    let post = if session.fresh {
        0
    } else {
        events::synthetic_post(actor).len()
    };
    let rx = rows.iter().filter(|l| l.kind == "rx").collect::<Vec<_>>();
    ensure!(
        log.rx.len() == initial + post && rx.len() == log.rx.len() && initial > 0,
        "synthetic feed count"
    );
    let join = &rows[signal_position(rows, Join, 0)?];
    let joined = &rows[signal_position(rows, Joined, 0)?];
    let last = rx[initial - 1];
    ensure!(
        join.seq < rx[0].seq
            && join.at <= log.rx[0].at
            && last.seq < joined.seq
            && last.at <= joined.at
            && last.at <= session.worker(role)?.time(Joined)?,
        "synthetic input outside Join"
    );
    if !session.fresh {
        let open = &rows[signal_position(rows, if actor { Enqueued } else { Observe }, 0)?];
        ensure!(
            open.seq < rx[initial].seq && open.at <= log.rx[initial].at,
            "synthetic input before signal"
        );
        if actor {
            let sent = &rows[position(rows, wire(Link::In), 1)?];
            let after = &rows[position(rows, wire(Link::In), 2)?];
            let begin = log
                .deliveries
                .iter()
                .filter(|w| w.link == Link::In)
                .nth(2)
                .ok_or_else(|| eyre!("missing After"))?
                .begin;
            ensure!(
                rx[rx.len() - 1].seq < sent.seq && sent.seq < after.seq && sent.at <= begin,
                "synthetic result after pulse"
            );
        } else {
            // 監督側の送信は先行し得る。子が受け取って記録するのは feed の後。
            let close = &rows[signal_position(rows, Inspect, 1)?];
            ensure!(
                rx[rx.len() - 1].seq < close.seq,
                "synthetic input after second Inspect"
            );
        }
    }
    Ok(())
}

fn verify<T: Record>(
    session: &run::Session,
    role: Role,
    saved: &Recorded<T>,
    bytes: &[u8],
) -> Result<Vec<Line>> {
    let owner = session.worker(role)?;
    let rows = read_rows(bytes, &saved.progress, owner.id.launched, owner.exited)?;
    validate(session, role, saved, &rows)?;
    if let Some(log) = saved.record.game()
        && log.source == Mode::Synthetic
    {
        synthetic_feeds(session, role, log, &rows)?;
    }
    Ok(rows)
}
// 合成対の冷再読だけで実施する。別コピーの行から progress と外側の
// SHA-256 を再計算し、原本と同じ復号・照合を通した後の拒否理由を問う。
pub(super) struct Case<'a, T> {
    session: &'a run::Session,
    role: Role,
    saved: &'a Recorded<T>,
    rows: &'a [Line],
}
fn rejection(name: &str, digest: &str, expected: &str, result: Result<()>) -> Result<()> {
    let Err(err) = result else {
        bail!("forged journal accepted: {name}")
    };
    ensure!(
        err.to_string() == expected,
        "wrong rejection for {name}: {err}"
    );
    eprintln!("P6 {name} {digest} {err}");
    Ok(())
}
fn contents(rows: &[Line]) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    for line in rows {
        serde_json::to_writer(&mut bytes, line)?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}
impl<T: Record> Case<'_, T> {
    fn reseal(
        &self,
        change: impl FnOnce(&mut Recorded<T>, &mut [Line]) -> Result<()>,
    ) -> Result<(Recorded<T>, Vec<u8>, String)> {
        let mut altered = self.saved.clone();
        let mut rows = self.rows.to_vec();
        change(&mut altered, &mut rows)?;
        let bytes = contents(&rows)?;
        altered.progress = hash(&bytes);
        let raw = encode(&altered)?;
        let digest = hash(raw.as_bytes());
        let copy: Recorded<T> = run::seal(raw.as_bytes(), &digest)?;
        Ok((copy, bytes, digest))
    }
    fn point(&self, last: bool) -> Result<Vec<Drain>> {
        let (copy, bytes, _) = self.reseal(|record, rows| {
            for d in &mut record.drains {
                if last {
                    d.begin = d.end;
                } else {
                    d.end = d.begin;
                }
                rows[position(rows, drain(d.link), 0)?].body = encode(d)?;
            }
            Ok(())
        })?;
        verify(self.session, self.role, &copy, &bytes)?;
        Ok(copy.drains)
    }
    #[cfg(test)]
    fn accept(
        &self,
        change: impl FnOnce(&mut Recorded<T>, &mut [Line]) -> Result<()>,
    ) -> Result<()> {
        let (copy, bytes, _) = self.reseal(change)?;
        verify(self.session, self.role, &copy, &bytes).map(drop)
    }
    fn reject(
        &self,
        name: &str,
        expected: &str,
        change: impl FnOnce(&mut Recorded<T>, &mut [Line]) -> Result<()>,
    ) -> Result<()> {
        let (copy, bytes, digest) = self.reseal(change)?;
        ensure!(
            digest != hash(encode(self.saved)?.as_bytes()),
            "unchanged participant copy"
        );
        rejection(
            name,
            &digest,
            expected,
            verify(self.session, self.role, &copy, &bytes).map(drop),
        )
    }
}
fn position(rows: &[Line], kind: &str, n: usize) -> Result<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| r.kind == kind)
        .nth(n)
        .map(|(i, _)| i)
        .ok_or_else(|| eyre!("no {kind} {n}"))
}
fn swap_payloads(rows: &mut [Line], i: usize, j: usize) -> Result<()> {
    ensure!(i < j, "control order");
    let (left, right) = rows.split_at_mut(j);
    std::mem::swap(&mut left[i].kind, &mut right[0].kind);
    std::mem::swap(&mut left[i].body, &mut right[0].body);
    Ok(())
}
fn feed_cases(case: &Case<'_, GameLog>) -> Result<()> {
    let actor = case.role == Role::Gateway;
    let initial = events::synthetic_pre(actor, case.session.fresh).len();
    let flip = |name: &str, reason: &str, i: usize, j: usize| -> Result<()> {
        case.reject(name, reason, |_, rows| {
            swap_payloads(rows, i, j)?;
            let tied = rows[j].at;
            for line in &mut rows[i..j] {
                line.at = tied;
            }
            Ok(())
        })
    };
    flip(
        "pre_after_joined",
        "synthetic input outside Join",
        position(case.rows, "rx", initial - 1)?,
        signal_position(case.rows, Signal::Joined, 0)?,
    )?;
    if case.session.fresh {
        return Ok(());
    }
    let open = signal_position(
        case.rows,
        if actor {
            Signal::Enqueued
        } else {
            Signal::Observe
        },
        0,
    )?;
    let first = position(case.rows, "rx", initial)?;
    let early = |name: &str, reason: &str, at: u64| -> Result<()> {
        case.reject(name, reason, |copy, rows| {
            let input = &mut copy.record.rx[initial];
            input.at = at;
            rows[first].body = encode(input)?;
            Ok(())
        })
    };
    let boundary = if actor {
        let ack: memory::Closed = case
            .saved
            .record
            .deliveries
            .iter()
            .find(|w| w.link == Link::Control && w.send)
            .ok_or_else(|| eyre!("missing ACK"))?
            .value()?;
        let q = position(case.rows, "action", 0)?;
        if case.rows[q].at < ack.finished {
            early(
                "rx_before_ack_ready",
                "World before ACK prepared",
                ack.finished - 1,
            )?;
        }
        ack.finished
    } else {
        case.saved.record.pre.at
    };
    if case.rows[open].at > boundary {
        early(
            if actor {
                "rx_before_enqueued"
            } else {
                "rx_before_observe"
            },
            "synthetic input before signal",
            case.rows[open].at - 1,
        )?;
    }
    flip(
        if actor {
            "enqueued_after_input"
        } else {
            "observe_after_input"
        },
        "synthetic input before signal",
        open,
        first,
    )?;
    if !actor {
        flip(
            "post_after_inspect",
            "synthetic input after second Inspect",
            position(case.rows, "rx", case.saved.record.rx.len() - 1)?,
            signal_position(case.rows, Signal::Inspect, 1)?,
        )?;
    }
    Ok(())
}
fn gateway_cases(case: &Case<'_, GameLog>) -> Result<()> {
    if case.role != Role::Gateway {
        return Ok(());
    }
    let q = position(case.rows, "action", 0)?;
    let grant = position(case.rows, "control", 0)?;
    case.reject(
        "q_before_permission",
        "journal order or body: expected control",
        |_, rows| {
            swap_payloads(rows, grant, q)?;
            let late = rows[q].at;
            for r in &mut rows[grant..q] {
                r.at = late;
            }
            Ok(())
        },
    )?;
    let ack = position(case.rows, "control", 1)?;
    for ties in [false, true] {
        case.reject(
            if ties {
                "ack_before_q_tied"
            } else {
                "ack_before_q"
            },
            "journal order or body: expected action",
            |_, rows| {
                swap_payloads(rows, q, ack)?;
                if ties {
                    let late = rows[ack].at;
                    for r in &mut rows[q..ack] {
                        r.at = late;
                    }
                }
                Ok(())
            },
        )?;
    }
    let emission = case
        .saved
        .record
        .response
        .as_ref()
        .ok_or_else(|| eyre!("missing take"))?;
    let take = emission.trigger.seq;
    let take = position(
        case.rows,
        "rx",
        usize::try_from(take.checked_sub(1).ok_or_else(|| eyre!("take sequence"))?)?,
    )?;
    let result = position(case.rows, "ingress", 1)?;
    case.reject(
        "result_before_take",
        "result outside take handling",
        |_, rows| swap_payloads(rows, take, result),
    )?;
    case.reject(
        "early_result_line",
        "journal before completion: ingress",
        |_, rows| {
            // 通常は結果を回収行の時刻へ戻す。両者が同時なら D 以後の
            // After も同じ時刻に戻し、本文を変えずに完了前の行を作る。
            let end = emission.result.end;
            let last = if rows[take].at < end {
                result
            } else {
                position(rows, "ingress", 2)?
            };
            let early = rows[take].at;
            for r in &mut rows[take + 1..=last] {
                r.at = early;
            }
            Ok(())
        },
    )?;
    Ok(())
}
fn relay_cases(case: &Case<'_, RelayLog>) -> Result<()> {
    let incoming = position(case.rows, "ingress", 1)?;
    case.reject(
        "journal_after_disposition",
        "journal operation reversed: disposition",
        |saved, rows| {
            let late = until(saved.record.disposition, 1)?;
            for line in &mut rows[incoming..] {
                line.at = line.at.max(late);
            }
            Ok(())
        },
    )?;
    if case.saved.record.discarded.is_none() {
        case.reject(
            "late_relay_disposition",
            "journal operation reversed: egress",
            |saved, _| {
                saved.record.disposition = until(saved.record.output[1].begin, 1)?;
                Ok(())
            },
        )?;
        let out = position(case.rows, "egress", 1)?;
        case.reject(
            "relay_egress_first",
            "journal order or body: expected ingress",
            |_, rows| swap_payloads(rows, incoming, out),
        )?;
    }
    Ok(())
}
fn coordinator_cases(case: &Case<'_, database::Coordinator>) -> Result<()> {
    let drain = case
        .saved
        .drains
        .iter()
        .find(|d| d.link == Link::Control)
        .ok_or_else(|| eyre!("missing control drain"))?;
    let resolution = case
        .saved
        .record
        .resolution
        .as_ref()
        .ok_or_else(|| eyre!("missing resolution"))?;
    let pass = resolution.reply.is_some();
    let out = |i| {
        case.saved
            .record
            .wires
            .iter()
            .enumerate()
            .filter(|(_, w)| w.link == Link::Out)
            .nth(i)
            .map(|(idx, _)| idx)
            .ok_or_else(|| eyre!("missing output"))
    };
    let reply = out(1)?;
    case.reject(
        "ack_journal_after_close",
        "journal operation reversed: guard close",
        |saved, rows| {
            let ack = position(rows, "control", 1)?;
            let late = until(saved.record.closed.ok_or_else(|| eyre!("no closure"))?, 1)?;
            for line in &mut rows[ack..] {
                line.at = line.at.max(late);
            }
            Ok(())
        },
    )?;
    case.reject(
        "close_after_drain",
        "journal operation reversed: control-end",
        |saved, _| {
            let mut later = until(drain.begin, 1)?;
            if pass {
                let after = until(saved.record.wires[reply].end, 1)?;
                let grant: memory::Permission = saved
                    .record
                    .wires
                    .iter()
                    .find(|w| w.link == Link::Control && w.send)
                    .ok_or_else(|| eyre!("missing permission"))?
                    .value()?;
                if after < until(grant.granted, 750 * MS)? {
                    later = later.max(after);
                }
            }
            saved.record.closed = Some(later);
            Ok(())
        },
    )?;
    if pass {
        case.reject(
            "reply_before_control_end",
            "journal operation reversed: egress",
            |saved, rows| {
                let w = &mut saved.record.wires[reply];
                w.begin = drain
                    .end
                    .checked_sub(1)
                    .ok_or_else(|| eyre!("drain time"))?;
                rows[position(rows, "egress", 1)?].body = encode(w)?;
                Ok(())
            },
        )?;
    }
    let last = 1 + usize::from(pass);
    let after = out(last)?;
    case.reject(
        "after_before_self_cut",
        "journal operation reversed: egress",
        |saved, rows| {
            let w = &mut saved.record.wires[after];
            w.begin = resolution
                .cut
                .observed
                .checked_sub(1)
                .ok_or_else(|| eyre!("cut time"))?;
            rows[position(rows, "egress", last)?].body = encode(w)?;
            Ok(())
        },
    )?;
    Ok(())
}
pub fn wire(link: Link) -> &'static str {
    match link {
        Link::Control => "control",
        Link::Own => "own",
        Link::In => "ingress",
        Link::Out => "egress",
    }
}
pub fn drain(link: Link) -> &'static str {
    match link {
        Link::Control => "control-end",
        Link::Own => "own-end",
        Link::In => "ingress-end",
        Link::Out => "egress-end",
    }
}

// 非接続検査用の原列を検査器とは独立に組む。時計が同値の処理は挿入順を保つ。
#[cfg(test)]
pub(super) fn exercise(world: &run::World, m: &run::Archives, q: u64, d: u64) -> Result<()> {
    use Link::*;
    use Role::*;
    fn make<T: Record>(
        s: &run::Session,
        role: Role,
        record: &T,
        closes: &[(Link, u64, u64)],
    ) -> Result<(Recorded<T>, Vec<Line>)> {
        let w = s.worker(role)?;
        let mut rows: Vec<Line> = vec![];
        let mut add = |kind: &str, at, body| {
            rows.push(Line {
                seq: 0,
                at,
                kind: kind.into(),
                body,
            })
        };
        add("participant", s.authorized, encode(&w.id)?);
        for signal in &w.signals {
            add("signal", signal.at, encode(&signal.event)?);
        }
        if let Some(log) = record.game() {
            for r in &log.rx {
                add("rx", r.at, encode(r)?);
            }
            for t in &log.tx {
                add("action", t.at, encode(t)?);
            }
            for t in &log.maintenance {
                add("maintenance", t.at, encode(t)?);
            }
        }
        for wire_row in record.wires() {
            add(wire(wire_row.link), wire_row.end, encode(wire_row)?);
        }
        let mut drains = vec![];
        for &(link, begin, end) in closes {
            let row = Drain {
                link,
                inode: w.id.links[&link],
                begin,
                end,
            };
            add(drain(link), end, encode(&row)?);
            drains.push(row);
        }
        rows.sort_by_key(|r| r.at);
        for (i, row) in rows.iter_mut().enumerate() {
            row.seq = i as u64 + 1;
        }
        let raw = contents(&rows)?;
        let saved = Recorded {
            record: record.clone(),
            drains,
            progress: hash(&raw),
        };
        Ok((saved, rows))
    }
    fn archive<T: Record>(
        s: &run::Session,
        role: Role,
        record: &T,
        closes: &[(Link, u64, u64)],
        ends: &mut Ends,
    ) -> Result<()> {
        let (saved, rows) = make(s, role, record, closes)?;
        ends.participant(s, role, &saved, &contents(&rows)?, true)
    }
    let [s, n] = &world.sessions;
    let mut ends = Ends::default();
    let mut next = Ends::default();
    let own = (Own, d + 23, d + 25);
    let resumed = m.returned.pre.at + 12;
    let new = (Own, resumed, resumed);
    let ingress = (In, d + 3, d + 7);
    let gateway = [(Control, q + 3, q + 6), own, ingress];
    // 単一のゲーム役の原列に限って、実機分岐を通常の verify で検査する。
    // サーバー入場、全標本の実機要件や監督の資格をこの資料で代用しない。
    for (session, role, record, drains) in [
        (s, Gateway, &m.first, gateway.as_slice()),
        (s, Receiver, &m.partner, &[]),
        (n, Gateway, &m.returned, &[new]),
        (n, Receiver, &m.other_return, &[]),
    ] {
        let mut connected = record.clone();
        connected.source = Mode::Physical;
        let worker = session.worker(role)?;
        let inspect = worker.time(Signal::Inspect)?;
        let leave = worker.time(Signal::Leave)?;
        connected.prepared.at = inspect + 350 * MS;
        let tick = events::Packet::from(&events::Outgoing::ClientTickEnd(
            azalea::protocol::packets::game::ServerboundClientTickEnd {},
        ))?;
        let select = events::Packet::from(&events::Outgoing::SetCarriedItem(
            azalea::protocol::packets::game::ServerboundSetCarriedItem { slot: 0 },
        ))?;
        let tx = |at, high, packet| events::Tx {
            at,
            high,
            ecs: 1,
            packet,
        };
        connected.maintenance = vec![
            tx(inspect - 1, connected.prepared.high, tick.clone()),
            tx(connected.prepared.at + 1, connected.prepared.high, select),
            tx(leave - 1, connected.final_sample.high, tick),
        ];
        connected.finish = Some(events::Finish {
            requested: leave + 1,
            disconnected: leave + 2,
            stopped: leave + 3,
            received: connected.rx.len() as u64,
            maintenance: 3,
            actions: connected.tx.len(),
            errors: 0,
            reason: None,
        });
        let (saved, rows) = make(session, role, &connected, drains)?;
        verify(session, role, &saved, &contents(&rows)?)?;
        let case = Case {
            session,
            role,
            saved: &saved,
            rows: &rows,
        };
        case.reject("short_client_wait", "World preparation wait", |log, _| {
            log.record.prepared.at -= 1;
            Ok(())
        })?;
        // 最初の Inspect 時に維持処理が継続中。再接続では待機だけでよい。
        let inside = |_: &mut Recorded<GameLog>, rows: &mut [Line]| {
            let i = position(rows, "maintenance", 0)?;
            let j = signal_position(rows, Signal::Inspect, 0)?;
            swap_payloads(rows, i, j)?;
            rows[i].at = inspect;
            rows[j].at = inspect + 1;
            Ok(())
        };
        if session.fresh {
            case.accept(inside)?;
        } else {
            case.reject("client_setup_occupied", "World hotbar preparation", inside)?;
        }
        let tail = |start: u64, end: u64| {
            move |copy: &mut Recorded<GameLog>, rows: &mut [Line]| {
                let i = position(rows, "maintenance", 2)?;
                let j = signal_position(rows, Signal::Leave, 0)?;
                swap_payloads(rows, i, j)?;
                let t = &mut copy.record.maintenance[2];
                t.at = start;
                rows[j].body = encode(t)?;
                rows[i].at = leave;
                rows[j].at = end;
                Ok(())
            }
        };
        // read と write の二つを requested の一点に置ける。
        case.accept(tail(leave - 1, leave + 1))?;
        // read の直後から write の直前まで維持処理が進んでもよい。
        case.accept(tail(leave, leave + 2))?;
        case.reject(
            "client_both_exit_locks",
            "World connection read",
            tail(leave - 1, leave + 3),
        )?;
        case.reject(
            "client_read_occupied",
            "World connection read",
            tail(leave - 1, leave + 2),
        )?;
        case.reject(
            "client_write_occupied",
            "World disconnect write",
            tail(leave, leave + 3),
        )?;

        let mut arriving = connected.clone();
        let mut packet = arriving.rx[17].clone();
        packet.seq = arriving.final_sample.high + 1;
        packet.at = leave;
        arriving.finish.as_mut().unwrap().received = packet.seq;
        arriving.rx.push(packet);
        let (received, entries) = make(session, role, &arriving, drains)?;
        verify(session, role, &received, &contents(&entries)?)?;
        let rxcase = Case {
            session,
            role,
            saved: &received,
            rows: &entries,
        };
        let update = |start: u64, end: u64| {
            move |copy: &mut Recorded<GameLog>, rows: &mut [Line]| {
                let packet = copy.record.rx.last_mut().unwrap();
                let row = rows.last_mut().unwrap();
                packet.at = start;
                row.body = encode(packet)?;
                row.at = end;
                Ok(())
            }
        };
        rxcase.accept(update(leave, leave + 1))?;
        rxcase.accept(update(leave + 1, leave + 2))?;
        rxcase.reject(
            "client_read_blocked_by_rx",
            "World connection read",
            update(leave - 1, leave + 2),
        )?;
        rxcase.reject(
            "client_write_blocked_by_rx",
            "World disconnect write",
            update(leave, leave + 3),
        )?;
        rxcase.reject(
            "client_request_in_rx",
            "LocalSet receive across request",
            update(leave, leave + 2),
        )?;
        rxcase.reject(
            "client_disconnect_in_rx",
            "LocalSet receive across disconnect",
            update(leave + 1, leave + 3),
        )?;

        if role == Gateway && !session.fresh {
            let trigger = connected.rx.len() - 1;
            let wait = |queued: u64, published: u64, behind: bool| {
                move |_: &mut Recorded<GameLog>, rows: &mut [Line]| {
                    let open = signal_position(rows, Signal::Enqueued, 0)?;
                    let take = position(rows, "rx", trigger)?;
                    let result = position(rows, wire(In), 1)?;
                    let pulse = position(rows, wire(In), 2)?;
                    if behind {
                        rows[open..=take].rotate_left(1);
                        for (i, row) in rows[open..=take].iter_mut().enumerate() {
                            row.seq = (open + i + 1) as u64;
                        }
                        rows[take].at = queued;
                    } else {
                        rows[open].at = queued;
                    }
                    rows[result].at = published;
                    rows[pulse].at = d + 3;
                    Ok(())
                }
            };
            // Enqueued の直後か、After 送信の直前に healthy の取得が可能。
            case.accept(wait(q + 10, d + 3, false))?;
            case.accept(wait(q + 11, d + 2, true))?;
            case.reject(
                "client_result_wait_occupied",
                "World result wait",
                wait(q + 11, d + 3, true),
            )?;
            case.reject(
                "client_result_wait_tied",
                "World result wait",
                wait(q + 10, d + 3, true),
            )?;
        }
        eprintln!(
            "P6 physical journal {role:?} reconnect={} boundaries accepted",
            session.fresh
        );
    }
    archive(s, Gateway, &m.first, &gateway, &mut ends)?;
    archive(s, Receiver, &m.partner, &[], &mut ends)?;
    archive(
        s,
        Coordinator,
        &m.coordinator,
        &[(Control, q + 5, q + 6), own, (Out, d + 5, d + 9)],
        &mut ends,
    )?;
    archive(
        s,
        Relay,
        &m.relay,
        &[(In, d + 4, d + 6), (Out, d + 6, d + 8)],
        &mut ends,
    )?;
    ends.check(false, true)?;
    archive(n, Gateway, &m.returned, &[new], &mut next)?;
    archive(n, Receiver, &m.other_return, &[], &mut next)?;
    archive(n, Coordinator, &m.resumed, &[new], &mut next)?;
    next.check(true, true)?;

    // 子が応答行を記録する前に監督が応答を受け取ることはある。
    let (mut original, mut rows) = make(s, Gateway, &m.first, &gateway)?;
    for event in [Signal::Joined, Signal::Enqueued] {
        let i = signal_position(&rows, event, 0)?;
        rows[i].at += 1;
    }
    let bytes = contents(&rows)?;
    original.progress = hash(&bytes);
    verify(s, Gateway, &original, &bytes)?;
    let initial = Case {
        session: s,
        role: Gateway,
        saved: &original,
        rows: &rows,
    };
    initial.reject(
        "pre_after_parent_joined",
        "synthetic input outside Join",
        |_, rows| {
            let last = position(rows, "rx", events::synthetic_pre(true, false).len() - 1)?;
            let joined = signal_position(rows, Signal::Joined, 0)?;
            rows[last].at = rows[joined].at;
            Ok(())
        },
    )?;
    initial.reject(
        "late_result_journal",
        "synthetic result after pulse",
        |_, rows| {
            let sent = position(rows, wire(In), 1)?;
            let pulse = position(rows, wire(In), 2)?;
            rows[sent].at = d + 3;
            rows[pulse].at = d + 3;
            Ok(())
        },
    )?;

    // 準備標本の後、別の排他取得でフラグを設定する前に slot 0 が送られた。
    // 最後の選択行と親子の Ready は同じ時刻。行順と親の上限は両方必要。
    let mut choosing = m.first.clone();
    let slot = |slot| {
        events::Packet::from(&events::Outgoing::SetCarriedItem(
            azalea::protocol::packets::game::ServerboundSetCarriedItem { slot },
        ))
    };
    choosing.maintenance.push(events::Tx {
        at: choosing.prepared.at + 1,
        high: choosing.prepared.high,
        ecs: 1,
        packet: slot(0)?,
    });
    let (mut selected, mut rows) = make(s, Gateway, &choosing, &gateway)?;
    let ready = signal_position(&rows, Signal::Ready, 0)?;
    let choose = position(&rows, "maintenance", 0)?;
    rows[choose].at = rows[ready].at;
    let bytes = contents(&rows)?;
    selected.progress = hash(&bytes);
    let rows = read_rows(
        &bytes,
        &selected.progress,
        s.worker(Gateway)?.id.launched,
        s.worker(Gateway)?.exited,
    )?;
    validate(s, Gateway, &selected, &rows)?;
    let selection = Case {
        session: s,
        role: Gateway,
        saved: &selected,
        rows: &rows,
    };
    selection.reject(
        "selection_after_child_ready",
        "World selection after Ready",
        |_, rows| swap_payloads(rows, choose, ready),
    )?;
    selection.reject(
        "selection_after_parent_ready",
        "World selection after Ready",
        |_, rows| {
            rows[choose].at += 1;
            rows[ready].at += 2;
            Ok(())
        },
    )?;
    selection.reject(
        "selection_other_slot",
        "World selection other slot",
        |copy, rows| {
            let tx = &mut copy.record.maintenance[0];
            tx.packet = slot(1)?;
            rows[choose].body = encode(tx)?;
            Ok(())
        },
    )?;

    // 監督から Inspect が先に送られ、相手は最後の在庫処理を終えてから受信する。
    let mut arriving = m.partner.clone();
    arriving.rx.last_mut().unwrap().at = d + 106;
    let (mut saved, mut rows) = make(s, Receiver, &arriving, &[])?;
    let inspect = signal_position(&rows, Signal::Inspect, 1)?;
    let last = position(&rows, "rx", arriving.rx.len() - 1)?;
    swap_payloads(&mut rows, inspect, last)?;
    rows[inspect].at = d + 106;
    rows[last].at = d + 107;
    let raw = contents(&rows)?;
    saved.progress = hash(&raw);
    verify(s, Receiver, &saved, &raw)?;

    // 共通の排他検査は、実機にあり得る独立な受信を許す。同じ時計値でも
    // 未観測の受信が標本直前の同期行より前に済んでいる場合は拒否。
    let mut tied = m.other_return.clone();
    let mut next_rx = tied.rx[17].clone();
    next_rx.seq = tied.pre.high + 1;
    next_rx.at = tied.pre.at;
    tied.post.high = next_rx.seq;
    tied.final_sample.high = next_rx.seq;
    tied.rx.push(next_rx);
    let (mut saved, mut rows) = make(n, Receiver, &tied, &[])?;
    let before = signal_position(&rows, Signal::Begin, 0)?;
    rows[before].at = tied.pre.at;
    let rx = position(&rows, "rx", tied.rx.len() - 1)?;
    assert_eq!(rows[rx].at, rows[before].at);
    saved.progress = hash(&contents(&rows)?);
    validate(n, Receiver, &saved, &rows)?;
    assert!(synthetic_feeds(n, Receiver, &tied, &rows).is_err());
    Case {
        session: n,
        role: Receiver,
        saved: &saved,
        rows: &rows,
    }
    .reject(
        "tied_unobserved_reception",
        "World sample boundary",
        |_, rows| swap_payloads(rows, before, rx),
    )?;
    // 実機側では Q の排他を解いた後、同期処理の ACK 送信より先に
    // 別スレッドが回収を処理してもよい。単一の子の記録だけを調べる。
    let mut delayed = s.clone();
    let worker = delayed.workers.get_mut(&Gateway).unwrap();
    worker
        .signals
        .iter_mut()
        .find(|r| r.event == Signal::Enqueued)
        .unwrap()
        .at = q + 16;
    let mut game = m.first.clone();
    let ack = game
        .deliveries
        .iter_mut()
        .find(|w| w.link == Control && w.send)
        .unwrap();
    ack.begin = q + 13;
    ack.end = q + 13;
    // 維持送信も実際の Azalea 型から用意して受信上限に結び、終了時点を照合。
    let tick = events::Packet::from(&events::Outgoing::ClientTickEnd(
        azalea::protocol::packets::game::ServerboundClientTickEnd {},
    ))?;
    for (high, at) in [
        (194, game.prepared.at - 1),
        (194, game.pre.at),
        (194, game.pre.at),
        (194, q - 2),
        (194, q + 1),
        (197, d + 299),
    ] {
        game.maintenance.push(events::Tx {
            at,
            high,
            ecs: 1,
            packet: tick.clone(),
        });
    }
    game.source = Mode::Physical;
    game.finish = Some(events::Finish {
        requested: d + 301,
        disconnected: d + 302,
        stopped: d + 303,
        received: 197,
        maintenance: game.maintenance.len(),
        actions: 1,
        reason: None,
        errors: 0,
    });
    let (mut saved, mut rows) = make(
        &delayed,
        Gateway,
        &game,
        &[(Control, q + 14, q + 15), own, ingress],
    )?;
    // 同じ時刻の維持送信 2 件の間に Begin を置く。
    let begin = signal_position(&rows, Signal::Begin, 0)?;
    let same = position(&rows, "maintenance", 1)?;
    assert_eq!(rows[begin].at, rows[same].at);
    swap_payloads(&mut rows, begin, same)?;
    saved.progress = hash(&contents(&rows)?);
    verify(&delayed, Gateway, &saved, &contents(&rows)?)?;
    // 同じ行順を合成の同期窓に当てはめると不成立。
    assert_eq!(
        synthetic_feeds(&delayed, Gateway, &game, &rows)
            .unwrap_err()
            .to_string(),
        "synthetic input before signal"
    );
    let case = Case {
        session: &delayed,
        role: Gateway,
        saved: &saved,
        rows: &rows,
    };
    case.reject(
        "sample_during_maintenance",
        "World sample boundary",
        |_, rows| {
            let i = position(rows, "maintenance", 0)?;
            rows[i].at = game.prepared.at + 1;
            Ok(())
        },
    )?;
    case.reject("maintenance_during_enqueue", "World before Q", |_, rows| {
        let i = position(rows, "maintenance", 3)?;
        rows[i].at = q;
        Ok(())
    })?;
    case.reject(
        "maintenance_during_ack",
        "World before ACK prepared",
        |copy, rows| {
            let i = position(rows, "maintenance", 4)?;
            let t = &mut copy.record.maintenance[4];
            t.at = q;
            rows[i].body = encode(t)?;
            Ok(())
        },
    )?;
    case.reject(
        "maintenance_wrong_high",
        "journal transmit boundary",
        |copy, rows| {
            let i = position(rows, "maintenance", 5)?;
            let t = &mut copy.record.maintenance[5];
            t.high = 196;
            rows[i].body = encode(t)?;
            Ok(())
        },
    )?;
    eprintln!(
        "P6 concurrent gateway result before ACK and overlapping equal shutdown times accepted"
    );
    Ok(())
}

#[test]
fn private_loss_partial_journal_survives_producer_loss() -> Result<()> {
    let fd = unsafe { libc::memfd_create(c"local-test".as_ptr(), libc::MFD_CLOEXEC) };
    ensure!(fd >= 0, "test journal target");
    let source = unsafe { File::from_raw_fd(fd) };
    let (sink, mut recording) = Recording::spawn(source.try_clone()?)?;
    let m = sink.metadata()?;
    let mut out = Endpoint::new(sink, (m.dev(), m.ino()))?;
    let start = now()?;
    let q = events::q_packet()?;
    out.push("action", encode(&q)?)?;
    let hash = out.digest();
    // 操作側を終端原本の出力前に失っても、監督側の最終読出しが可能。
    drop(out);
    recording.finish()?;
    let mut raw = vec![0; source.metadata()?.len().try_into()?];
    source.read_exact_at(&mut raw, 0)?;
    let rows = read_rows(&raw, &hash, start, now()?)?;
    assert_eq!(rows.len(), 1);
    rows[0].expect("action", &q, start)?;
    assert!(rows[0].expect("unknown", &q, start).is_err());
    raw.pop();
    assert!(read_rows(&raw, &hash, start, now()?).is_err());
    Ok(())
}
