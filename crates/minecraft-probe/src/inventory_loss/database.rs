//! 通常 Store の同期確定、交代、読取専用検査。
use super::*;
use memory::{Closed, Cut, Entry, Permission, Refusal, Resolution, Snapshot};
use persistence::{Commit, Delivery, EnqueueAuthority, Error, Message, Source, Store, Writer};
use postgres::{Client, NoTls};

include!("../use_effects/cluster.rs");

pub(super) fn check_pg(id: &Identity, owner: &Process) -> Result<()> {
    id.check(owner)?;
    ensure!(
        id.version == 170012
            && id.started_us > 0
            && id.configs.len() == 5
            && id.bin.is_absolute()
            && id.bin.canonicalize()? == id.bin
            && digest(&id.bin.join("postgres"))? == POSTGRES
            && digest(&id.bin.join("initdb"))? == INITDB,
        "wrong PG build"
    );
    Ok(())
}
pub(super) fn binaries() -> Result<PathBuf> {
    let dir = PathBuf::from(std::env::var("EMO_PG17_BIN")?).canonicalize()?;
    ensure!(
        dir.is_absolute()
            && dir.canonicalize()? == dir
            && digest(&dir.join("postgres"))? == POSTGRES
            && digest(&dir.join("initdb"))? == INITDB,
        "registration PG binaries"
    );
    Ok(dir)
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ingest {
    pub entry: Entry,
    pub started: u64,
    pub ack: u64,
    pub sequence: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Applied {
    pub inputs: Vec<Ingest>,
    pub revision: i64,
    pub writer: i64,
    pub begin: u64,
    pub end: u64,
    pub sha256: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Coordinator {
    pub wires: Vec<Wire>,
    pub acquired: u64,
    pub applied: Vec<Applied>,
    pub claims: Vec<String>,
    pub refusals: Vec<Refusal>,
    pub closed: Option<u64>,
    pub resolution: Option<Resolution>,
}
fn source<'a>(l: &'a Life, e: &'a Entry) -> Source<'a> {
    Source {
        world_id: &l.world,
        world_epoch: 1,
        world_boot_id: &l.boot,
        source_id: &e.source,
        source_boot_id: &e.boot,
        source_seq: e.sequence,
    }
}
fn ingest(store: &mut Store, l: &Life, w: Writer, e: Entry) -> Result<Ingest> {
    let started = now()?;
    let ack = store.ingest(w, &e.id, source(l, &e), e.raw.as_bytes())?;
    ensure!(!ack.duplicate && ack.sequence > 0, "input was not new");
    Ok(Ingest {
        entry: e,
        started,
        ack: now()?,
        sequence: ack.sequence,
    })
}
fn commit(store: &mut Store, w: Writer, s: &Snapshot, inputs: Vec<Ingest>) -> Result<Applied> {
    let rev = i64::try_from(s.core.revision())?;
    let desired = inputs
        .iter()
        .map(|i| (i.sequence, i.entry.id.clone()))
        .collect::<Vec<_>>();
    ensure!(
        store.pending_inputs(w.scope)? == desired,
        "input order or missing acknowledgement"
    );
    let state = serde_json::to_vec(s)?;
    let payload = if rev == 1 {
        s.reserved.as_ref().map(encode).transpose()?
    } else {
        None
    };
    let messages = match (&s.reserved, &payload) {
        (Some(op), Some(raw)) => vec![Message {
            id: &op.life.message,
            payload: raw.as_bytes(),
        }],
        _ => vec![],
    };
    let begin = now()?;
    let revision = store.commit(
        w,
        Commit {
            id: &format!("state.{rev}"),
            expected_revision: rev - 1,
            state: &state,
            digest: persistence::digest(&state),
            inputs: &inputs
                .iter()
                .map(|i| i.entry.id.as_str())
                .collect::<Vec<_>>(),
            messages: &messages,
        },
    )?;
    let end = now()?;
    ensure!(revision == rev, "state revision");
    let f = store
        .frame(w.scope, None)?
        .ok_or_else(|| eyre!("missing state"))?;
    ensure!(
        f.revision == rev
            && f.writer_epoch == w.epoch
            && f.state == state
            && f.digest == persistence::digest(&state)
            && f.inputs == desired.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
            && f.message_ids.len() == messages.len(),
        "durable state mismatch"
    );
    Ok(Applied {
        inputs,
        revision,
        writer: w.epoch,
        begin,
        end,
        sha256: hash(&state),
    })
}
fn apply(
    store: &mut Store,
    l: &Life,
    w: Writer,
    state: &Snapshot,
    entries: Vec<Entry>,
) -> Result<Applied> {
    let inputs = entries
        .into_iter()
        .map(|e| ingest(store, l, w, e))
        .collect::<Result<_>>()?;
    commit(store, w, state, inputs)
}
fn inspect(store: &mut Store, l: &Life, s: &Snapshot) -> Result<Vec<Refusal>> {
    let list = store.outbox(l.scope(), None)?;
    ensure!(
        list.len() == 1
            && list[0].id == l.message
            && list[0].revision == 1
            && list[0].committed_epoch == 1
            && list[0].delivery == Delivery::Unknown
            && list[0].evidence.is_none(),
        "execution not uniquely unknown"
    );
    let before = store.frame(l.scope(), None)?;
    let attempts = s.refusals()?;
    let lookup = store.outbox(l.scope(), Some(&l.message))?;
    ensure!(
        lookup.len() == 1
            && lookup[0].delivery == Delivery::Unknown
            && store.frame(l.scope(), None)? == before
            && store.pending_inputs(l.scope())?.is_empty(),
        "lookup side effects"
    );
    Ok(attempts)
}
pub(super) fn coordinate(a: &Admit, ports: &Ports) -> Result<Coordinator> {
    let l = &a.life;
    let dsn = a.dsn()?;
    let mut store = Store::connect(&dsn)?;
    let w = store.acquire(l.scope())?;
    let acquired = now()?;
    let mut log = Coordinator {
        wires: vec![],
        acquired,
        applied: vec![],
        claims: vec![],
        refusals: vec![],
        closed: None,
        resolution: None,
    };
    let own = &ports[&Link::Own];
    if a.fresh {
        ensure!(w.epoch == 2, "unregistered takeover");
        let frame = store
            .frame(l.scope(), None)?
            .ok_or_else(|| eyre!("missing prior state"))?;
        ensure!(
            frame.revision == 2 && frame.writer_epoch == 1,
            "prior frame"
        );
        let previous: Snapshot = decode(&frame.state)?;
        let old = Writer { epoch: 1, ..w };
        ensure!(
            matches!(store.claim(old, &l.message), Err(Error::Fenced)),
            "old writer claim"
        );
        log.claims.push("Fenced".into());
        ensure!(
            matches!(store.claim(w, &l.message), Err(Error::PriorEpoch)),
            "new writer old intent"
        );
        log.claims.push("PriorEpoch".into());
        log.refusals.extend(inspect(&mut store, l, &previous)?);
        let current: Observation = own.read()?;
        own.finish()?;
        let (state, inputs) = previous.resume(current)?;
        log.applied.push(apply(&mut store, l, w, &state, inputs)?);
        log.refusals.extend(inspect(&mut store, l, &state)?);
    } else {
        ensure!(
            w.epoch == 1
                && store.frame(l.scope(), None)?.is_none()
                && store.outbox(l.scope(), None)?.is_empty(),
            "nonfresh branch"
        );
        let result = &ports[&Link::Out];
        let control = &ports[&Link::Control];
        let mut authority = EnqueueAuthority::connect(&dsn, a.gateway.process.pid)?;
        ensure!(result.read::<Pulse>()? == Pulse::Before, "route not live");
        let pre: Observation = own.read()?;
        let accepted = ingest(&mut store, l, w, Entry::body(l, &pre, 1)?)?;
        let (s, inputs) = Snapshot::first(l, &a.gateway, pre)?;
        ensure!(inputs == [accepted.entry.clone()], "selection source");
        let commit = commit(&mut store, w, &s, vec![accepted])?;
        let payload = store.claim(w, &l.message)?;
        let claimed = now()?;
        log.claims.push("Claimed".into());
        ensure!(
            payload
                == serde_json::to_vec(s.reserved.as_ref().ok_or_else(|| eyre!("missing intent"))?)?,
            "wrong claim"
        );
        machine::child_fd(
            a.gateway.process.pid,
            Link::Control.fd(),
            a.gateway.links[&Link::Control],
        )?;
        let guard = authority.begin(w, &l.message, &payload)?;
        let granted = now()?;
        let ticket = Permission {
            committed: commit.end,
            claimed,
            granted,
            writer: w.epoch,
            actuator: a.gateway.clone(),
            sha256: hash(&payload),
            payload: String::from_utf8(payload)?,
            revision: commit.revision,
        };
        log.applied.push(commit);
        control.send(&ticket)?;
        let response = control.recv(until(granted, 750 * MS)?)?;
        if let Ok(rejected) = response.value::<memory::Rejected>() {
            ensure!(
                rejected.gateway == a.gateway.nonce
                    && rejected.message == l.message
                    && rejected.at >= granted
                    && rejected.at <= response.end
                    && rejected.status == "NOT_SENT",
                "unverified refusal"
            );
            guard.close()?;
            control.finish()?;
            bail!("NOT_SENT {}", response.raw)
        }
        let ack: Closed = response.value()?;
        ensure!(
            ack.gateway == a.gateway.nonce
                && ack.message == l.message
                && ack.q >= granted
                && ack.q < until(granted, 600 * MS)?
                && ack.q <= ack.finished
                && ack.finished <= now()?,
            "wrong closure ACK"
        );
        guard.close()?;
        let closed = now()?;
        ensure!(closed < until(granted, 750 * MS)?, "guard closure deadline");
        log.closed = Some(closed);
        control.finish()?;
        ensure!(
            matches!(store.claim(w, &l.message), Err(Error::AlreadyClaimed)),
            "duplicate claim"
        );
        log.claims.push("AlreadyClaimed".into());
        let deadline = until(ack.q, 12 * SECONDS)?;
        let mut reply = None;
        while let Some(wire) = result.next(deadline)? {
            ensure!(reply.is_none(), "duplicate response");
            let r: Response = wire.value()?;
            r.check(l, &a.gateway, wire.end)?;
            ensure!(r.q == ack.q, "response for another send");
            reply = Some(r);
        }
        let cut = Cut {
            message: l.message.clone(),
            deadline,
            observed: now()?,
        };
        let resolution = Resolution::inspect(l, &a.gateway, ack, reply, cut)?;
        let after = result.recv(until(deadline, 3 * SECONDS)?)?;
        ensure!(
            after.value::<Pulse>()? == Pulse::After,
            "late or duplicate result"
        );
        result.finish()?;
        let post: Observation = own.read()?;
        own.finish()?;
        let (state, entries) = s.result(resolution.clone(), post)?;
        log.applied.push(apply(&mut store, l, w, &state, entries)?);
        log.resolution = Some(resolution);
        log.refusals = inspect(&mut store, l, &state)?;
    }
    log.wires = records(ports)?;
    Ok(log)
}

pub(super) fn recover(dsn: &str, l: &Life) -> Result<()> {
    let mut store = Store::connect(dsn)?;
    match store.recover_enqueue(l.scope(), &l.message) {
        Ok(()) | Err(Error::AdmissionDenied) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

// 故障試行の経路には再配送を流さない。別の scope で履歴入力だけを検査する。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Replay {
    pub initial: Applied,
    pub copies: Vec<(usize, i64, String)>,
    pub quarantined: Vec<i64>,
}
fn historical(l: &Life, source: &Response) -> Result<Entry> {
    Ok(Entry::new(
        l,
        "history",
        "recorded",
        &source.connection,
        1,
        encode(source)?,
    ))
}
fn conflicts(e: &Entry) -> Result<[Entry; 2]> {
    let mut changed: Response = decode(e.raw.as_bytes())?;
    let mut a = e.clone();
    a.sequence = 2;
    changed.issued = until(changed.issued, 1)?;
    a.raw = encode(&changed)?;
    let mut b = e.clone();
    b.id.push_str(".alias");
    changed.issued = until(changed.issued, 1)?;
    b.raw = encode(&changed)?;
    Ok([a, b])
}
pub(super) fn replay(dsn: &str, l: &Life, reply: &Response) -> Result<Replay> {
    let mut store = Store::connect(dsn)?;
    let first = store.acquire(l.scope())?;
    let e = historical(l, reply)?;
    let s = Snapshot::history(l, &e)?;
    let initial = apply(&mut store, l, first, &s, vec![e.clone()])?;
    let frame = store
        .frame(l.scope(), None)?
        .ok_or_else(|| eyre!("missing replay"))?;
    let mut copies = vec![(1, frame.revision, hash(&frame.state))];
    let w = store.acquire(l.scope())?;
    ensure!(
        first.epoch == 1
            && w.epoch == 2
            && matches!(
                store.ingest(first, &e.id, source(l, &e), e.raw.as_bytes()),
                Err(Error::Fenced)
            ),
        "late previous writer"
    );
    for n in 2..=100 {
        timing::proceed()?;
        let ack = store.ingest(w, &e.id, source(l, &e), e.raw.as_bytes())?;
        ensure!(
            ack.duplicate && ack.sequence == initial.inputs[0].sequence,
            "replay ACK"
        );
        if n == 2 || n == 100 {
            let current = store
                .frame(l.scope(), None)?
                .ok_or_else(|| eyre!("lost replay"))?;
            ensure!(
                current == frame
                    && store.pending_inputs(l.scope())?.is_empty()
                    && store.input(l.scope(), &e.id)?.as_deref() == Some(e.raw.as_bytes())
                    && store.outbox(l.scope(), None)?.is_empty(),
                "replay changed state"
            );
            copies.push((n, current.revision, hash(&current.state)));
        }
    }
    let mut quarantined = vec![];
    for other in conflicts(&e)? {
        let Err(Error::ConflictingInput(id)) =
            store.ingest(w, &other.id, source(l, &other), other.raw.as_bytes())
        else {
            bail!("quarantine")
        };
        quarantined.push(id);
    }
    ensure!(
        store.frame(l.scope(), None)?.as_ref() == Some(&frame),
        "quarantine changed state"
    );
    Ok(Replay {
        initial,
        copies,
        quarantined,
    })
}

const TABLES: [&str; 11] = [
    "schema_versions",
    "agent_heads",
    "input_journal",
    "quarantined_inputs",
    "core_frames",
    "applied_inputs",
    "outbound_messages",
    "dispatch_claims",
    "dispatch_admissions",
    "dispatch_receipts",
    "legacy_dispatch_claims",
];
pub(super) type Rows = BTreeMap<String, Vec<Value>>;
pub(super) fn rows(dsn: &str) -> Result<Rows> {
    let mut client = Client::connect(dsn, NoTls)?;
    let mut tx = client
        .build_transaction()
        .read_only(true)
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .start()?;
    let names=tx.query("SELECT relname FROM pg_class WHERE relnamespace='emo_store'::regnamespace AND relkind IN ('r','v','m','f','p')",&[])?
        .iter().map(|r|r.get::<_,String>(0)).collect::<BTreeSet<_>>();
    ensure!(
        names == TABLES.iter().map(|s| s.to_string()).collect(),
        "non-raw database"
    );
    tx.batch_execute("SET LOCAL timezone='UTC'; SET LOCAL bytea_output='hex'")?;
    let mut rows = Rows::new();
    for table in TABLES {
        timing::proceed()?;
        let data = tx.query(
            &format!("SELECT row_to_json(t)::text FROM emo_store.{table} t ORDER BY 1"),
            &[],
        )?;
        ensure!(data.len() < 100, "row count");
        rows.insert(
            table.into(),
            data.iter()
                .map(|r| unique::decode::<Value>(r.get::<_, &str>(0).as_bytes()))
                .collect::<serde_json::Result<_>>()?,
        );
    }
    tx.commit()?;
    Ok(rows)
}
fn bytea(raw: &[u8]) -> String {
    format!(
        "\\x{}",
        raw.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )
}
fn digest_bytea(raw: &[u8]) -> String {
    format!("\\x{}", hash(raw))
}

// 保存された全列から各期待行を一度だけ消費し、余りを拒否する。
pub(super) struct Verify {
    remaining: Rows,
    seq: i64,
    ticket: i64,
}
impl Verify {
    pub fn new(rows: Rows) -> Result<Self> {
        let mut check = Self {
            remaining: rows,
            seq: 0,
            ticket: 0,
        };
        for (i, sql) in [
            include_bytes!("../../../persistence/migrations/0001_state_store.sql").as_slice(),
            include_bytes!("../../../persistence/migrations/0002_enqueue_admission.sql").as_slice(),
        ]
        .iter()
        .enumerate()
        {
            check.take(
                "schema_versions",
                json!({"version":i+1,"sql_digest":digest_bytea(sql)}),
            )?;
        }
        Ok(check)
    }
    fn take(&mut self, table: &str, expected: Value) -> Result<()> {
        let rows = self
            .remaining
            .get_mut(table)
            .ok_or_else(|| eyre!("missing table"))?;
        let i = rows
            .iter()
            .position(|r| {
                let mut row = r.clone();
                let time = match table {
                    "input_journal" | "quarantined_inputs" => Some("received_at"),
                    "dispatch_claims" => Some("claimed_at"),
                    _ => None,
                };
                if let Some(key) = time {
                    let Some(stamp) = row.as_object_mut().and_then(|obj| obj.remove(key)) else {
                        return false;
                    };
                    if !stamp
                        .as_str()
                        .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())
                    {
                        return false;
                    }
                }
                row == expected
            })
            .ok_or_else(|| eyre!("missing or mismatched row in {table}"))?;
        rows.swap_remove(i);
        Ok(())
    }
    fn input(&mut self, l: &Life, e: &Entry, n: i64, quarantine: bool) -> Result<()> {
        let mut row = json!({"agent_id":ACTOR,"branch_id":l.branch,"record_id":e.id,"world_id":l.world,"world_epoch":1,"world_boot_id":l.boot,
            "source_id":e.source,"source_boot_id":e.boot,"source_seq":e.sequence,"payload":bytea(e.raw.as_bytes()),"digest":digest_bytea(e.raw.as_bytes())});
        if quarantine {
            row["quarantine_id"] = json!(n);
            self.take("quarantined_inputs", row)
        } else {
            row["ingest_seq"] = json!(n);
            self.take("input_journal", row)
        }
    }
    pub fn state(
        &mut self,
        l: &Life,
        state: &Snapshot,
        inputs: &[Entry],
        a: &Applied,
    ) -> Result<()> {
        let rev = state.core.revision();
        let bytes = serde_json::to_vec(state)?;
        let writer = if rev == 3 { 2 } else { 1 };
        ensure!(
            a.revision == rev as i64
                && a.writer == writer
                && a.sha256 == hash(&bytes)
                && a.inputs.len() == inputs.len()
                && a.begin <= a.end,
            "state commit"
        );
        let mut time = 0;
        for (position, (i, e)) in a.inputs.iter().zip(inputs).enumerate() {
            self.seq += 1;
            ensure!(
                i.sequence == self.seq
                    && i.entry == *e
                    && i.started > 0
                    && i.started >= time
                    && i.started <= i.ack
                    && i.ack <= a.begin,
                "ingest order or ACK"
            );
            time = i.ack;
            self.input(l, e, self.seq, false)?;
            self.take("applied_inputs",json!({"agent_id":ACTOR,"branch_id":l.branch,"record_id":e.id,"revision":rev,"position":position}))?;
        }
        self.take("core_frames",json!({"agent_id":ACTOR,"branch_id":l.branch,"revision":rev,"writer_epoch":writer,
            "commit_id":format!("state.{rev}"),"state_bytes":bytea(&bytes),"state_digest":digest_bytea(&bytes)}))
    }
    pub fn execution(&mut self, l: &Life, g: &Process, op: &Intent) -> Result<()> {
        self.ticket += 1;
        self.head(l, 3)?;
        let bytes = serde_json::to_vec(op)?;
        self.take(
            "outbound_messages",
            json!({"agent_id":ACTOR,"branch_id":l.branch,"message_id":l.message,"revision":1,
            "payload":bytea(&bytes),"digest":digest_bytea(&bytes)}),
        )?;
        self.take(
            "dispatch_claims",
            json!({"agent_id":ACTOR,"branch_id":l.branch,"message_id":l.message,"claimed_epoch":1}),
        )?;
        self.take("dispatch_admissions",json!({"agent_id":ACTOR,"branch_id":l.branch,"message_id":l.message,"ticket":self.ticket,
            "actuator_host":g.host,"actuator_boot":g.boot,"pid_namespace":g.namespace,"actuator_uid":g.uid,"actuator_pid":g.pid,
            "process_start":g.start,"closed_by":"gateway_boundary"}))
    }
    fn head(&mut self, l: &Life, n: i64) -> Result<()> {
        self.take("agent_heads",json!({"agent_id":ACTOR,"branch_id":l.branch,"writer_epoch":2,"state_revision":n,"latest_frame":n}))
    }
    pub fn history(&mut self, l: &Life, r: &Replay, reply: &Response) -> Result<()> {
        self.head(l, 1)?;
        let e = historical(l, reply)?;
        let s = Snapshot::history(l, &e)?;
        self.state(l, &s, std::slice::from_ref(&e), &r.initial)?;
        ensure!(
            r.copies == [1, 2, 100].map(|n| (n, 1, r.initial.sha256.clone()))
                && r.quarantined == [1, 2],
            "replay checks"
        );
        for (i, other) in conflicts(&e)?.iter().enumerate() {
            self.input(l, other, i as i64 + 1, true)?;
        }
        Ok(())
    }
    pub fn finish(self) -> Result<()> {
        ensure!(
            self.remaining.len() == TABLES.len()
                && TABLES
                    .iter()
                    .all(|k| self.remaining.get(*k).is_some_and(Vec::is_empty)),
            "unexpected PG rows"
        );
        Ok(())
    }
}
