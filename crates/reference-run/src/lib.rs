//! Single-actor REFERENCE_ONLY coordinator over the PostgreSQL Core store and fixture world.
mod model;
mod world;
use model::{Observation, Receipt, Snapshot, hash};
use persistence::{Commit, Delivery, Frame, Message, Scope, Source, Store, Writer, digest};
use postgres::config::Host;
use serde_json::{Value, json};
use world::World;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum StopAfter {
    Selection,
    Claim,
    Effect,
}

pub struct Run {
    connection: String,
    store: Store,
    world: World,
}
fn local(url: &str) -> Result<()> {
    let cfg: postgres::Config = url.parse()?;
    if !cfg.get_hostaddrs().is_empty()
        || cfg.get_hosts().is_empty()
        || !cfg
            .get_hosts()
            .iter()
            .all(|h| matches!(h,Host::Unix(path) if path.is_absolute()))
    {
        return Err("an explicit local PostgreSQL Unix socket directory is required".into());
    }
    Ok(())
}
fn id(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 100
        || !value.as_bytes()[0].is_ascii_alphanumeric()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
    {
        return Err("invalid reference ID (1..100 ASCII identifier characters)".into());
    }
    Ok(())
}
fn read_snapshot(frame: &Frame, scope: Scope) -> Result<Snapshot> {
    let s: Snapshot = serde_json::from_slice(&frame.state)?;
    if s.revision != frame.revision
        || s.agent != scope.agent_id
        || s.branch != scope.branch_id
        || s.input_ids != frame.inputs
        || s.open
            .iter()
            .map(|a| &a.message_id)
            .ne(frame.message_ids.iter())
    {
        return Err("frame metadata does not match the saved lineage".into());
    }
    s.restore()?;
    Ok(s)
}
impl Run {
    pub fn connect(url: &str) -> Result<Self> {
        local(url)?;
        Ok(Self {
            connection: url.to_owned(),
            store: Store::connect(url)?,
            world: World::connect(url)?,
        })
    }
    // One local coordinator per life branch. The session lock disappears on
    // process death, while T06a's durable writer fence survives it.
    fn writer_guard(&self, s: Scope) -> Result<postgres::Client> {
        id(s.agent_id)?;
        id(s.branch_id)?;
        let mut client = postgres::Client::connect(&self.connection, postgres::NoTls)?;
        let key = format!("reference-run/{}/{}", s.agent_id, s.branch_id);
        client.query_one("SELECT pg_advisory_lock(hashtextextended($1,0))", &[&key])?;
        Ok(client)
    }
    fn head(&mut self, s: Scope) -> Result<(Frame, Snapshot)> {
        let f = self
            .store
            .frame(s, None)?
            .ok_or("reference scope is not initialized")?;
        let snap = read_snapshot(&f, s)?;
        Ok((f, snap))
    }
    fn publish(&mut self, w: Writer, s: &Snapshot, commit_id: &str) -> Result<()> {
        let bytes = serde_json::to_vec(s)?;
        let action = s.open.as_ref().map(serde_json::to_vec).transpose()?;
        let messages: Vec<_> = s
            .open
            .iter()
            .zip(action.as_deref())
            .map(|(a, bytes)| Message {
                id: &a.message_id,
                payload: bytes,
            })
            .collect();
        let inputs: Vec<_> = s.input_ids.iter().map(String::as_str).collect();
        self.store.commit(
            w,
            Commit {
                id: commit_id,
                expected_revision: s.revision - 1,
                state: &bytes,
                digest: digest(&bytes),
                inputs: &inputs,
                messages: &messages,
            },
        )?;
        Ok(())
    }
    fn input(&mut self, w: Writer, id: &str, stream: &str, seq: i64, bytes: &[u8]) -> Result<()> {
        self.store.ingest(
            w,
            id,
            Source {
                world_id: "reference-world",
                world_epoch: 1,
                world_boot_id: "fixture-v1",
                source_id: stream,
                source_boot_id: "stream-v1",
                source_seq: seq,
            },
            bytes,
        )?;
        Ok(())
    }
    pub fn init(&mut self, s: Scope) -> Result<Value> {
        let _guard = self.writer_guard(s)?;
        self.store.init()?;
        if self.store.frame(s, None)?.is_some() {
            return self.inspect(s, None);
        }
        let w = self.store.acquire(s)?;
        self.world.init(s)?;
        self.publish(
            w,
            &Snapshot::initial(s.agent_id, s.branch_id)?,
            "reference.init",
        )?;
        self.inspect(s, None)
    }
    /// REQUEST is the idempotency key for one logical fixture action.
    pub fn step(&mut self, s: Scope, request: &str, stop: Option<StopAfter>) -> Result<Value> {
        let _guard = self.writer_guard(s)?;
        self.step_locked(s, request, stop)
    }
    fn step_locked(&mut self, s: Scope, request: &str, stop: Option<StopAfter>) -> Result<Value> {
        id(request)?;
        if let Some(rev) = self
            .store
            .committed_revision(s, &format!("settle.{request}"))?
        {
            return self.inspect(s, Some(rev));
        }
        let (f, prev) = self.head(s)?;
        if let Some(open) = &prev.open {
            if open.request != request {
                return Err("a previous request has an unresolved outbox entry; use resume".into());
            }
            let w = self.store.acquire(s)?;
            return self.reconcile(w, &f, &prev);
        }
        let scene_id = format!("scene.{request}");
        let observation = self.world.observe(s)?;
        let input_bytes = serde_json::to_vec(&observation)?;
        // A durable but unapplied scene from a crashed ingest owns this position.
        // Require its original request ID before selecting another action.
        if self
            .store
            .pending_inputs(s)?
            .iter()
            .any(|(_, id)| id != &scene_id)
        {
            return Err(
                "resume the pending journal input before accepting a different request".into(),
            );
        }
        let w = self.store.acquire(s)?;
        self.input(w, &scene_id, "scene", observation.sequence, &input_bytes)?;
        let next = model::select(&prev, &hash(&f.state), request, &observation)?;
        self.publish(w, &next, &format!("select.{request}"))?;
        if stop == Some(StopAfter::Selection) {
            return self.inspect(s, None);
        }
        let action = next.open.as_ref().ok_or("missing published intent")?;
        let claimed = self.store.claim(w, &action.message_id)?;
        if claimed != serde_json::to_vec(action)? {
            return Err("claimed bytes differ from saved intent".into());
        }
        if stop == Some(StopAfter::Claim) {
            return self.inspect(s, None);
        }
        self.world.apply_claimed(s, &claimed)?;
        if stop == Some(StopAfter::Effect) {
            return self.inspect(s, None);
        }
        let (f, state) = self.head(s)?;
        self.reconcile(w, &f, &state)
    }
    fn reconcile(&mut self, w: Writer, frame: &Frame, snap: &Snapshot) -> Result<Value> {
        let s = w.scope;
        let Some(intent) = &snap.open else {
            return self.inspect(s, None);
        };
        let dispatch = self
            .store
            .outbox(s, Some(&intent.message_id))?
            .pop()
            .ok_or("missing outbox record")?;
        let Some(evidence) = self.world.receipt(s, &intent.message_id)? else {
            if dispatch.delivery == Delivery::Confirmed {
                return Err("confirmed receipt absent from fixture world".into());
            }
            return self.inspect(s, None);
        };
        if dispatch.delivery == Delivery::Pending {
            return Err("world effect exists without a durable claim".into());
        }
        let expected = Receipt::expected(intent)?;
        let observed: Receipt = serde_json::from_slice(&evidence)?;
        if evidence != serde_json::to_vec(&expected)? {
            return Err("world receipt does not match exact encoded action and observation".into());
        }
        self.store.confirm(w, &intent.message_id, &evidence)?;
        let rid = format!("result.{}", intent.request);
        self.input(w, &rid, "result", expected.after.sequence, &evidence)?;
        let settled = model::settle(snap, &hash(&frame.state), &observed)?;
        self.publish(w, &settled, &format!("settle.{}", intent.request))?;
        self.inspect(s, None)
    }
    pub fn resume(&mut self, s: Scope) -> Result<Value> {
        let _guard = self.writer_guard(s)?;
        let (frame, snap) = self.head(s)?;
        if snap.open.is_none()
            && let Some((_, rid)) = self.store.pending_inputs(s)?.first()
        {
            let req = rid
                .strip_prefix("scene.")
                .ok_or("unexpected pending input for a settled frame")?;
            return self.step_locked(s, req, None);
        }
        if snap.open.is_none() {
            return self.inspect(s, None);
        }
        let w = self.store.acquire(s)?;
        self.reconcile(w, &frame, &snap)
    }
    /// Historical frames are not re-evaluated. Dispatch state is explicitly
    /// labeled current, since receipts can arrive after the selected revision.
    pub fn inspect(&mut self, s: Scope, revision: Option<i64>) -> Result<Value> {
        let f = self.store.frame(s, revision)?.ok_or("unknown frame")?;
        let snap = read_snapshot(&f, s)?;
        let mut data = serde_json::to_value(&snap)?;
        data.as_object_mut()
            .expect("snapshot object")
            .remove("core_postcard_hex");
        let outbox = if let Some(intent) = &snap.open {
            let d = self
                .store
                .outbox(s, Some(&intent.message_id))?
                .pop()
                .ok_or("missing dispatch")?;
            Some(
                json!({"id":d.id,"status":format!("{:?}",d.delivery).to_uppercase(),"confirmed_evidence_sha256":d.evidence.as_ref().map(|v|hash(v))}),
            )
        } else {
            None
        };
        let mut inputs = Vec::new();
        for id in &f.inputs {
            let bytes = self.store.input(s, id)?.ok_or("missing historical input")?;
            inputs.push(json!({"id":id,"sha256":hash(&bytes),"value":serde_json::from_slice::<Value>(&bytes)?}));
        }
        Ok(
            json!({"commit_id":f.commit_id,"frame_sha256":hex::encode(f.digest),"snapshot":data,"inputs":inputs,"dispatch_at_read_time":outbox}),
        )
    }
    /// Compare one deterministic transition to its stored frame, with no writer
    /// acquisition, receipt reconciliation, dispatch or world calls.
    pub fn recompute(&mut self, s: Scope, revision: i64) -> Result<Value> {
        let f = self
            .store
            .frame(s, Some(revision))?
            .ok_or("unknown frame")?;
        let stored = read_snapshot(&f, s)?;
        let rebuilt = if revision == 1 {
            Snapshot::initial(s.agent_id, s.branch_id)?
        } else {
            let parent = self
                .store
                .frame(s, Some(revision - 1))?
                .ok_or("missing parent")?;
            let prev = read_snapshot(&parent, s)?;
            let rid = f.inputs.first().ok_or("missing transition input")?;
            let input = self.store.input(s, rid)?.ok_or("unknown input")?;
            match stored.phase.as_str() {
                "selected" => model::select(
                    &prev,
                    &hex::encode(parent.digest),
                    stored.request.as_deref().ok_or("missing request")?,
                    &serde_json::from_slice::<Observation>(&input)?,
                )?,
                "settled" => model::settle(
                    &prev,
                    &hex::encode(parent.digest),
                    &serde_json::from_slice::<Receipt>(&input)?,
                )?,
                _ => return Err("unknown transition kind".into()),
            }
        };
        let recomputed = digest(&serde_json::to_vec(&rebuilt)?);
        if recomputed != f.digest {
            return Err("recomputed frame digest mismatch".into());
        }
        Ok(json!({"revision":revision,"recomputed_sha256":hex::encode(recomputed),"matches":true}))
    }
}
