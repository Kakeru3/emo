//! Local REFERENCE_ONLY observation intake. Committed frames and durable admission cuts
//! have separate identities so reversing delivery order does not become a trait of the actor.
pub mod evidence;
pub mod input;
mod state;
use emo_contracts::{Contracts, sha256};
use input::{Event, Registration};
use persistence::{Commit, Frame, Scope, Source, Store, digest};
use postgres::{Client, NoTls, Row};
use serde_json::{Value, json};
pub use state::State;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const INSTALL: &str = include_str!("../install.sql");

pub struct Coordinator {
    registration: Registration,
    store: Store,
    db: Client,
    contracts: Contracts,
}
impl Registration {
    fn scope(&self) -> Scope<'_> {
        Scope {
            agent_id: &self.agent,
            branch_id: &self.branch,
        }
    }
}
impl Coordinator {
    /// Keep the local coordination lock for the whole command, including the
    /// durable cutoff and its commit. The Store still fences its actual writes.
    pub fn connect(url: &str, registration: Registration) -> Result<Self> {
        registration.validate()?;
        let cfg: postgres::Config = url.parse()?;
        if cfg.get_hosts().is_empty()
            || !cfg.get_hostaddrs().is_empty()
            || !cfg
                .get_hosts()
                .iter()
                .all(|h| matches!(h,postgres::config::Host::Unix(p) if p.is_absolute()))
        {
            return Err("use an absolute local PostgreSQL Unix socket".into());
        }
        let mut db = Client::connect(url, NoTls)?;
        db.batch_execute("SET synchronous_commit TO on")?;
        db.query_one(
            "SELECT pg_advisory_lock(hashtextextended($1,0))",
            &[&format!(
                "reference-run/{}/{}",
                registration.agent, registration.branch
            )],
        )?;
        Ok(Self {
            registration,
            store: Store::connect(url)?,
            db,
            contracts: Contracts::new()?,
        })
    }
    pub fn init(&mut self) -> Result<Value> {
        self.store.init()?;
        let mut tx = self.db.transaction()?;
        tx.query_one("SELECT pg_advisory_xact_lock(7104383441792452)", &[])?;
        tx.batch_execute(INSTALL)?;
        tx.commit()?;
        let scope = self.registration.scope();
        if self.store.frame(scope, None)?.is_none() {
            if !self.store.pending_inputs(scope)?.is_empty() {
                return Err("preexisting inputs in proposed new branch".into());
            }
            let w = self.store.acquire(scope)?;
            let bytes = serde_json::to_vec(&state::genesis(&self.registration)?)?;
            self.store.commit(
                w,
                Commit {
                    id: "cycle.genesis",
                    expected_revision: 0,
                    state: &bytes,
                    digest: digest(&bytes),
                    inputs: &[],
                    messages: &[],
                },
            )?;
        }
        self.replay(Some(0))
    }
    fn check_frame(frame: &Frame, state: &State, id: &str) -> Result<()> {
        let bytes = serde_json::to_vec(state)?;
        let ids = state.observations.iter().map(|e| &e.id).collect::<Vec<_>>();
        if frame.revision != state.revision
            || frame.commit_id != id
            || frame.state != bytes
            || frame.digest != digest(&bytes)
            || !frame.inputs.iter().eq(ids)
            || !frame.message_ids.is_empty()
        {
            return Err("saved frame, application order or source chain differs".into());
        }
        Ok(())
    }
    fn origin(&mut self) -> Result<State> {
        let root = self
            .store
            .frame(self.registration.scope(), Some(1))?
            .ok_or("uninitialized reference cycle scope")?;
        let s = state::genesis(&self.registration)?;
        Self::check_frame(&root, &s, "cycle.genesis")?;
        Ok(s)
    }
    pub fn deliver(&mut self, bytes: &[u8]) -> Result<Value> {
        self.origin()?;
        let (mut event, record) =
            input::verified_record(&self.contracts, &self.registration, bytes)?;
        // Even conflicting signed reports must reach the Store's quarantine;
        // only an existing immutable journal collision can bypass resolution.
        if let Err(e) = self.resolve_evidence(&mut event, &record)
            && !self.conflicting_input(&event, bytes)?
        {
            return Err(e);
        }
        let r = &self.registration;
        let w = self.store.acquire(r.scope())?;
        let ack = self.store.ingest(
            w,
            &event.id,
            Source {
                world_id: &r.world,
                world_epoch: r.world_epoch,
                world_boot_id: &r.world_boot,
                source_id: &event.source,
                source_boot_id: &r.streams[&event.source].boot,
                source_seq: event.sequence,
            },
            bytes,
        )?;
        Ok(
            json!({"record":event.id,"ingest_sequence":ack.sequence,"signed_sha256":event.signed_sha256,"duplicate":ack.duplicate}),
        )
    }
    fn verify_row(&mut self, row: Row) -> Result<Event> {
        let raw: &[u8] = row.get("payload");
        let (mut event, record) = input::verified_record(&self.contracts, &self.registration, raw)?;
        self.resolve_evidence(&mut event, &record)?;
        let r = &self.registration;
        if row.get::<_, &str>("record_id") != event.id
            || row.get::<_, &str>("world_id") != r.world
            || row.get::<_, i64>("world_epoch") != r.world_epoch
            || row.get::<_, &str>("world_boot_id") != r.world_boot
            || row.get::<_, &str>("source_id") != event.source
            || row.get::<_, &str>("source_boot_id") != r.streams[&event.source].boot
            || row.get::<_, i64>("source_seq") != event.sequence
            || row.get::<_, &[u8]>("digest") != digest(raw)
        {
            return Err("journal metadata differs from signed original".into());
        }
        Ok(event)
    }
    fn admitted(&mut self, cycle: i64, cutoff: i64) -> Result<Vec<Event>> {
        let r = &self.registration;
        let rows=self.db.query("SELECT j.record_id,j.world_id,j.world_epoch,j.world_boot_id,j.source_id,j.source_boot_id,j.source_seq,j.payload,j.digest
          FROM emo_store.input_journal j WHERE j.agent_id=$1 AND j.branch_id=$2 AND j.ingest_seq<=$3 AND NOT EXISTS
          (SELECT 1 FROM emo_store.applied_inputs a WHERE (a.agent_id,a.branch_id,a.record_id)=(j.agent_id,j.branch_id,j.record_id) AND a.revision<$4)",
          &[&r.agent,&r.branch,&cutoff,&(cycle+1)])?;
        let ms = state::cycle_ms(cycle)?;
        let mut eligible = Vec::new();
        for row in rows {
            let event = self.verify_row(row)?;
            if event.source_ms <= ms {
                eligible.push(event)
            }
        }
        Ok(state::select(eligible))
    }
    fn head_cycle(&mut self) -> Result<i64> {
        Ok(self
            .store
            .frame(self.registration.scope(), None)?
            .ok_or("uninitialized reference cycle scope")?
            .revision
            - 1)
    }
    fn seal(&mut self, cycle: i64) -> Result<Option<(i64, Vec<String>)>> {
        let r = &self.registration;
        let row = self.db.query_opt(
            "SELECT ingest_cutoff, ordered_ids FROM emo_cycle_intake.cuts
             WHERE agent_id=$1 AND branch_id=$2 AND cycle=$3",
            &[&r.agent, &r.branch, &cycle],
        )?;
        Ok(row.map(|row| (row.get(0), row.get(1))))
    }
    fn saved_admission(&mut self, cycle: i64) -> Result<(i64, Vec<Event>)> {
        let (cutoff, ids) = self.seal(cycle)?.ok_or("missing original admission cut")?;
        let events = self.admitted(cycle, cutoff)?;
        if !events.iter().map(|e| &e.id).eq(&ids) {
            return Err("saved admission differs from original journal boundary".into());
        }
        Ok((cutoff, events))
    }
    fn rebuild(&mut self, limit: i64) -> Result<State> {
        let mut s = self.origin()?;
        if !(0..=self.head_cycle()?).contains(&limit) {
            return Err("unknown saved cycle".into());
        }
        for cycle in 1..=limit {
            let (_, events) = self.saved_admission(cycle)?;
            s = state::apply(&s, cycle, events)?;
            let f = self
                .store
                .frame(self.registration.scope(), Some(s.revision))?
                .ok_or("missing committed cycle")?;
            Self::check_frame(&f, &s, &format!("cycle.{cycle}"))?;
        }
        Ok(s)
    }
    pub fn replay(&mut self, through: Option<i64>) -> Result<Value> {
        let limit = through.unwrap_or(self.head_cycle()?);
        let state = self.rebuild(limit)?;
        Ok(
            json!({"verified_through_cycle":limit,"verified_frames":limit+1,"state_sha256":sha256(&serde_json::to_vec(&state)?),"state":state}),
        )
    }
    pub fn tick(&mut self, cycle: i64, stop_after_seal: bool) -> Result<Value> {
        state::cycle_ms(cycle)?;
        let head = self.head_cycle()?;
        if cycle <= head {
            return self.replay(Some(cycle));
        }
        if cycle != head + 1 {
            return Err("only the immediately following cycle can be sealed".into());
        }
        let prior = self.rebuild(head)?;
        if self.seal(cycle)?.is_none() {
            let r = &self.registration;
            let row = self.db.query_one(
                "SELECT COALESCE(max(ingest_seq),0) FROM emo_store.input_journal
                 WHERE agent_id=$1 AND branch_id=$2",
                &[&r.agent, &r.branch],
            )?;
            let cutoff: i64 = row.get(0);
            let events = self.admitted(cycle, cutoff)?;
            let ids: Vec<_> = events.iter().map(|e| e.id.as_str()).collect();
            let r = &self.registration;
            self.db.execute(
                "INSERT INTO emo_cycle_intake.cuts(agent_id,branch_id,cycle,ingest_cutoff,ordered_ids)
                 VALUES($1,$2,$3,$4,$5)", &[&r.agent, &r.branch, &cycle, &cutoff, &ids],
            )?;
        }
        let (cutoff, events) = self.saved_admission(cycle)?;
        if stop_after_seal {
            return Ok(
                json!({"sealed_cycle":cycle,"ingest_cutoff":cutoff,"ordered_ids":events.iter().map(|e|&e.id).collect::<Vec<_>>(),"committed":false}),
            );
        }
        let next = state::apply(&prior, cycle, events)?;
        let bytes = serde_json::to_vec(&next)?;
        let ids: Vec<_> = next.observations.iter().map(|e| e.id.as_str()).collect();
        let w = self.store.acquire(self.registration.scope())?;
        self.store.commit(
            w,
            Commit {
                id: &format!("cycle.{cycle}"),
                expected_revision: prior.revision,
                state: &bytes,
                digest: digest(&bytes),
                inputs: &ids,
                messages: &[],
            },
        )?;
        self.replay(Some(cycle))
    }
    pub fn resume(&mut self) -> Result<Value> {
        let head = self.head_cycle()?;
        if self.seal(head + 1)?.is_some() {
            self.tick(head + 1, false)
        } else {
            self.replay(Some(head))
        }
    }
    pub fn history(&mut self) -> Result<Value> {
        self.origin()?;
        let r = &self.registration;
        let rows = self.db.query(
            r#"SELECT j.ingest_seq, j.record_id, j.digest, a.revision, a.position,
                       to_char(j.received_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
                FROM emo_store.input_journal j LEFT JOIN emo_store.applied_inputs a
                    USING(agent_id,branch_id,record_id)
                WHERE j.agent_id=$1 AND j.branch_id=$2 ORDER BY j.ingest_seq"#,
            &[&r.agent, &r.branch],
        )?;
        let arrivals: Vec<_> = rows
            .iter()
            .map(|row| {
                json!({
                    "receive_sequence": row.get::<_,i64>(0),
                    "received_at_utc": row.get::<_,&str>(5),
                    "record": row.get::<_,&str>(1),
                    "signed_sha256": format!("sha256:{}", hex::encode(row.get::<_,&[u8]>(2))),
                    "applied_revision": row.get::<_,Option<i64>>(3),
                    "position": row.get::<_,Option<i32>>(4)
                })
            })
            .collect();
        let seals = self.db.query(
            "SELECT cycle, ingest_cutoff, ordered_ids FROM emo_cycle_intake.cuts
             WHERE agent_id=$1 AND branch_id=$2 ORDER BY cycle",
            &[&r.agent, &r.branch],
        )?;
        let cuts: Vec<_> = seals
            .iter()
            .map(|row| {
                json!({
                    "cycle": row.get::<_,i64>(0), "ingest_cutoff": row.get::<_,i64>(1),
                    "normalized": row.get::<_,Vec<String>>(2)
                })
            })
            .collect();
        Ok(json!({"arrival":arrivals,"admissions":cuts,"committed_cycles":self.head_cycle()?}))
    }
}
