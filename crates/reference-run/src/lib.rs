//! Single-actor REFERENCE_ONLY coordinator over the PostgreSQL Core store and fixture world.
pub mod credit;
mod model;
mod projection;
mod research;
pub use research::InitialScene;
use std::sync::Arc;
mod source;
use projection::{Encoding, V1, V2};
mod world;
use model::{Receipt, Snapshot, hash};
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
    sources: postgres::Client,
    world: World,
    study_cache: Option<Arc<research::Study>>,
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
    id(scope.agent_id)?;
    id(scope.branch_id)?;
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
            sources: postgres::Client::connect(url, postgres::NoTls)?,
            world: World::connect(url)?,
            study_cache: None,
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
        self.verify_frame(s, &f, &snap)?;
        Ok((f, snap))
    }
    fn publish(&mut self, w: Writer, s: &Snapshot, commit_id: &str) -> Result<()> {
        if s.format != V2 && s.format != research::FORMAT {
            return Err("new frames require the stable encoding".into());
        }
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
        self.init_with_frame_storage(s, None)
    }
    pub fn init_with_frame_storage(
        &mut self,
        s: Scope,
        storage: Option<persistence::FrameStorage>,
    ) -> Result<Value> {
        let _guard = self.writer_guard(s)?;
        self.store.init_with_frame_storage(storage)?;
        if let Some(frame) = self.store.frame(s, None)? {
            return self.verified_response(s, frame.revision);
        }
        if !self.store.pending_inputs(s)?.is_empty() {
            return Err("pending initialization requires the original profile".into());
        }
        let register = self.world.begin_genesis(s, 900, true)?;
        let w = self.store.acquire(s)?;
        register.commit()?;
        self.publish(
            w,
            &Snapshot::initial(s.agent_id, s.branch_id, Encoding::Stable)?,
            "reference.init",
        )?;
        self.verified_response(s, 1)
    }
    /// Start a separate prospective branch from an actually adopted journal head.
    /// The operator authorizes external inputs via EMO_RESEARCH_{JOURNAL,PROVIDER}.
    pub fn research_init(&mut self, s: Scope, scene: InitialScene) -> Result<Value> {
        let _guard = self.writer_guard(s)?;
        self.store.init()?;
        if let Some(existing) = self.store.frame(s, None)? {
            let study = self
                .study(s)?
                .ok_or("existing branch uses another profile")?;
            if study.pin.scene != scene {
                return Err("research initial condition differs from existing branch".into());
            }
            return self.verified_response(s, existing.revision);
        }
        // A restart between ingest and genesis must reuse the original enrolled
        // prefix even when the independent training journal has since advanced.
        let pending = self.store.pending_inputs(s)?;
        if pending.iter().any(|(_, id)| id != research::INPUT) {
            return Err("unrelated pending initialization".into());
        }
        let saved = (!pending.is_empty())
            .then(|| source::research_pin(&mut self.sources, s, None))
            .transpose()?;
        self.research_genesis_locked(s, scene, saved)
    }
    fn research_genesis_locked(
        &mut self,
        s: Scope,
        scene: InitialScene,
        saved: Option<research::Pin>,
    ) -> Result<Value> {
        let study = research::Study::load(s, scene, saved.as_ref())?;
        let genesis = Snapshot::research_initial(&study.pin)?;
        let register = self
            .world
            .begin_genesis(s, scene.energy(), saved.is_some())?;
        let w = self.store.acquire(s)?;
        if saved.is_none() {
            self.store.ingest(
                w,
                research::INPUT,
                Source {
                    world_id: "research-life",
                    world_epoch: 1,
                    world_boot_id: "enrollment-v1",
                    source_id: "verified-c055-enrollment",
                    source_boot_id: "operator-v1",
                    source_seq: 0,
                },
                &serde_json::to_vec(&study.pin)?,
            )?;
        }
        register.commit()?;
        self.publish(w, &genesis, "research.init")?;
        self.study_cache = Some(Arc::new(study));
        self.verified_response(s, 1)
    }
    fn study(&mut self, s: Scope) -> Result<Option<Arc<research::Study>>> {
        let root = self
            .store
            .frame(s, Some(1))?
            .ok_or("missing branch origin")?;
        if root.commit_id != "research.init" {
            return Ok(None);
        }
        let pin = source::research_pin(&mut self.sources, s, Some(1))?;
        if self.study_cache.as_ref().is_none_or(|v| v.pin != pin) {
            self.study_cache = Some(Arc::new(research::Study::load(s, pin.scene, Some(&pin))?));
        }
        Ok(self.study_cache.clone())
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
            return self.verified_response(s, rev);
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
        let study = self.study(s)?;
        let next = model::select_with_study(
            &prev,
            &hash(&f.state),
            request,
            &observation,
            Encoding::Stable,
            study.as_deref(),
        )?;
        self.publish(w, &next, &format!("select.{request}"))?;
        if stop == Some(StopAfter::Selection) {
            return self.verified_response(s, next.revision);
        }
        let action = next.open.as_ref().ok_or("missing published intent")?;
        let claimed = self.store.claim(w, &action.message_id)?;
        if claimed != serde_json::to_vec(action)? {
            return Err("claimed bytes differ from saved intent".into());
        }
        if stop == Some(StopAfter::Claim) {
            return self.verified_response(s, next.revision);
        }
        self.world.apply_claimed(s, &claimed)?;
        if stop == Some(StopAfter::Effect) {
            return self.verified_response(s, next.revision);
        }
        let (f, state) = self.head(s)?;
        if f.revision != next.revision {
            return Err("branch moved before action reconciliation".into());
        }
        self.reconcile(w, &f, &state)
    }
    fn reconcile(&mut self, w: Writer, frame: &Frame, snap: &Snapshot) -> Result<Value> {
        let s = w.scope;
        let Some(intent) = &snap.open else {
            return self.verified_response(s, frame.revision);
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
            return self.verified_response(s, frame.revision);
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
        let settled = model::settle(snap, &hash(&frame.state), &observed, Encoding::Stable)?;
        self.publish(w, &settled, &format!("settle.{}", intent.request))?;
        self.verified_response(s, settled.revision)
    }
    pub fn resume(&mut self, s: Scope) -> Result<Value> {
        let _guard = self.writer_guard(s)?;
        let pending = self.store.pending_inputs(s)?;
        if let [(_, rid)] = pending.as_slice()
            && rid == research::INPUT
            && self.store.frame(s, None)?.is_none()
        {
            let pin = source::research_pin(&mut self.sources, s, None)?;
            return self.research_genesis_locked(s, pin.scene, Some(pin));
        }
        let (frame, snap) = self.head(s)?;
        if snap.open.is_none()
            && let Some((_, rid)) = pending.first()
        {
            let req = rid
                .strip_prefix("scene.")
                .ok_or("unexpected pending input for a settled frame")?;
            return self.step_locked(s, req, None);
        }
        if snap.open.is_none() {
            return self.verified_response(s, frame.revision);
        }
        let w = self.store.acquire(s)?;
        self.reconcile(w, &frame, &snap)
    }
    // A writer acknowledgement attests precisely the immutable revision it returns,
    // including idempotent lookups of completed requests below the current head.
    fn verified_response(&mut self, scope: Scope, revision: i64) -> Result<Value> {
        let frame = self
            .store
            .frame(scope, Some(revision))?
            .ok_or("unknown frame")?;
        let snapshot = read_snapshot(&frame, scope)?;
        self.verify_frame(scope, &frame, &snapshot)?;
        self.render(scope, &frame, &snapshot)
    }
    /// Historical frames are not re-evaluated. Dispatch state is explicitly
    /// labeled current, since receipts can arrive after the selected revision.
    pub fn inspect(&mut self, s: Scope, revision: Option<i64>) -> Result<Value> {
        let f = self.store.frame(s, revision)?.ok_or("unknown frame")?;
        let snap = read_snapshot(&f, s)?;
        let parent = self.parent(s, f.revision, &snap)?;
        source::verified(
            &mut self.sources,
            s,
            &f,
            &snap,
            parent.as_ref().map(|(p, _)| p),
        )?;
        self.render(s, &f, &snap)
    }
    fn render(&mut self, s: Scope, f: &Frame, snap: &Snapshot) -> Result<Value> {
        let mut data = serde_json::to_value(snap)?;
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
        let recomputed = self.verify_frame(s, &f, &stored)?;
        Ok(json!({"revision":revision,"recomputed_sha256":hex::encode(recomputed),"matches":true}))
    }
    /// Read the restored credit journal after recomputing its immutable source frame.
    pub fn outcome_evidence(&mut self, scope: Scope, revision: i64) -> Result<Value> {
        let f = self
            .store
            .frame(scope, Some(revision))?
            .ok_or("unknown frame")?;
        let snapshot = read_snapshot(&f, scope)?;
        self.verify_frame(scope, &f, &snapshot)?;
        let core = snapshot.restore()?;
        let ledger = core.ledger();
        Ok(
            json!({"frame_sha256":hex::encode(f.digest), "revision":revision,
            "journal":ledger.record_journal(), "measurement_owners":ledger.measurement_owners(),
            "credited":ledger.state().total_unique_credited_outcomes}),
        )
    }

    /// Apply the actual reference register law to a read-only observation before
    /// a decision. This path has no issued intent and creates no receipt.
    pub fn imagine_action(&mut self, scope: Scope, revision: i64, action: &str) -> Result<Value> {
        let f = self
            .store
            .frame(scope, Some(revision))?
            .ok_or("unknown frame")?;
        let snapshot = read_snapshot(&f, scope)?;
        self.verify_frame(scope, &f, &snapshot)?;
        if snapshot.open.is_some() {
            return Err("requires a pre-choice frame".into());
        }
        let predicted = snapshot.observation.after_action(action)?;
        Ok(
            json!({"predecision_frame_sha256":hex::encode(f.digest),"source_revision":revision,
           "before":snapshot.observation,"assumed_action":action,"predicted_after":predicted}),
        )
    }

    fn parent(
        &mut self,
        s: Scope,
        revision: i64,
        stored: &Snapshot,
    ) -> Result<Option<(Snapshot, String)>> {
        if revision == 1 {
            Ok(None)
        } else {
            let frame = self
                .store
                .frame(s, Some(revision - 1))?
                .ok_or("missing parent")?;
            let prev = read_snapshot(&frame, s)?;
            if prev.format == V2 && stored.format == V1 {
                return Err("legacy frame after stable profile".into());
            }
            Ok(Some((prev, hex::encode(frame.digest))))
        }
    }
    fn verify_frame(&mut self, s: Scope, f: &Frame, stored: &Snapshot) -> Result<[u8; 32]> {
        let study = self.study(s)?;
        // The settlement cites its as-issued forecast. Rebuild every precursor
        // before affirming a research frame or performing the next effect.
        if study.is_some() {
            for revision in 1..f.revision {
                let prior = self
                    .store
                    .frame(s, Some(revision))?
                    .ok_or("missing study prefix")?;
                let snapshot = read_snapshot(&prior, s)?;
                self.verify_one(s, &prior, &snapshot, study.as_deref())?;
            }
        }
        self.verify_one(s, f, stored, study.as_deref())
    }
    fn verify_one(
        &mut self,
        s: Scope,
        f: &Frame,
        stored: &Snapshot,
        study: Option<&research::Study>,
    ) -> Result<[u8; 32]> {
        let revision = f.revision;
        let parent = self.parent(s, revision, stored)?;
        let source = source::verified(
            &mut self.sources,
            s,
            f,
            stored,
            parent.as_ref().map(|(p, _)| p),
        )?;

        if stored.research.is_some() != study.is_some() {
            return Err("frame profile differs from original enrollment".into());
        }
        for &encoding in Encoding::allowed(&stored.format)? {
            let rebuilt = match (&parent, &source) {
                (None, source::Transition::Genesis) => {
                    Snapshot::initial(s.agent_id, s.branch_id, encoding)?
                }
                (None, source::Transition::ResearchGenesis) => {
                    Snapshot::research_initial(&study.as_ref().ok_or("missing enrollment")?.pin)?
                }
                (Some((prev, hash)), source::Transition::Selection { request, scene }) => {
                    model::select_with_study(prev, hash, request, scene, encoding, study)?
                }
                (Some((prev, hash)), source::Transition::Settlement(receipt)) => {
                    model::settle(prev, hash, receipt, encoding)?
                }
                _ => return Err("source/parent transition mismatch".into()),
            };
            let bytes = serde_json::to_vec(&rebuilt)?;
            let recomputed = digest(&bytes);
            if bytes == f.state && recomputed == f.digest {
                return Ok(recomputed);
            }
        }
        Err("recomputed frame digest mismatch".into())
    }
}

#[cfg(test)]
mod verification_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    #[ignore = "requires a disposable PostgreSQL 17 Unix socket database"]
    fn self_consistent_hash_of_a_forged_projection_does_not_authorize_replay_or_progress() {
        let url = std::env::var("EMO_TEST_DATABASE_URL").unwrap();
        for (encoding, selected) in [
            (Encoding::LegacyShort, false),
            (Encoding::Stable, false),
            (Encoding::Stable, true),
        ] {
            let agent = format!(
                "forged-projection-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let s = Scope {
                agent_id: &agent,
                branch_id: "test",
            };
            let mut run = Run::connect(&url).unwrap();
            run.store.init().unwrap();
            let mut snap = Snapshot::initial(&agent, "test", encoding).unwrap();
            let revision = if selected { 2 } else { 1 };
            if selected {
                run.init(s).unwrap();
            }
            let w = run.store.acquire(s).unwrap();
            let commit_id = if selected {
                let scene = snap.observation.clone();
                let parent = run.store.frame(s, Some(1)).unwrap().unwrap();
                snap = model::select(&snap, &hex::encode(parent.digest), "r", &scene, encoding)
                    .unwrap();
                snap.trace.as_mut().unwrap()["choice"]["selected"] = json!("recover");
                run.input(
                    w,
                    "scene.r",
                    "scene",
                    scene.sequence,
                    &serde_json::to_vec(&scene).unwrap(),
                )
                .unwrap();
                "select.r"
            } else {
                snap.state_summary["value_state"]["weight_update_count"] = json!(1);
                "reference.init"
            };
            let bytes = serde_json::to_vec(&snap).unwrap();
            let payload = snap.open.as_ref().map(|a| serde_json::to_vec(a).unwrap());
            let messages: Vec<_> = snap
                .open
                .iter()
                .zip(payload.as_deref())
                .map(|(a, bytes)| Message {
                    id: &a.message_id,
                    payload: bytes,
                })
                .collect();
            let inputs: Vec<_> = snap.input_ids.iter().map(String::as_str).collect();
            // Use a fresh test scope and the ordinary append-only store API.
            run.store
                .commit(
                    w,
                    Commit {
                        id: commit_id,
                        expected_revision: revision - 1,
                        state: &bytes,
                        digest: digest(&bytes),
                        inputs: &inputs,
                        messages: &messages,
                    },
                )
                .unwrap();
            assert!(run.inspect(s, Some(revision)).is_ok());
            for err in [
                run.recompute(s, revision),
                run.init(s),
                run.resume(s),
                run.step(s, "fresh", None),
            ] {
                assert!(
                    err.unwrap_err()
                        .to_string()
                        .contains("recomputed frame digest mismatch")
                );
            }
            assert_eq!(
                run.store.frame(s, None).unwrap().unwrap().revision,
                revision
            );
        }
    }
    fn seed_frame(run: &mut Run, w: Writer<'_>, s: &Snapshot, tag: &str, outbox_suffix: bool) {
        let bytes = serde_json::to_vec(s).unwrap();
        let mut payload = s.open.as_ref().map(|a| serde_json::to_vec(a).unwrap());
        if outbox_suffix {
            payload.as_mut().unwrap().push(b'\n');
        }
        let messages: Vec<_> = s
            .open
            .iter()
            .zip(payload.as_deref())
            .map(|(a, b)| Message {
                id: &a.message_id,
                payload: b,
            })
            .collect();
        let inputs: Vec<_> = s.input_ids.iter().map(String::as_str).collect();
        run.store
            .commit(
                w,
                Commit {
                    id: tag,
                    expected_revision: s.revision - 1,
                    state: &bytes,
                    digest: digest(&bytes),
                    inputs: &inputs,
                    messages: &messages,
                },
            )
            .unwrap();
    }

    #[test]
    #[ignore = "requires a disposable PostgreSQL 17 Unix socket database"]
    fn authentic_frames_require_the_actual_producer_wire_and_receipt_evidence() {
        let url = std::env::var("EMO_TEST_DATABASE_URL").unwrap();
        for encoding in [Encoding::LegacyShort, Encoding::Stable] {
            for case in [
                "scene-newline",
                "scene-unknown",
                "scene-order",
                "scene-provider",
                "outbox",
                "result-newline",
                "dispatch-newline",
                "valid",
            ] {
                let agent = format!(
                    "source-{}-{}-{}",
                    case,
                    std::process::id(),
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                );
                let scope = Scope {
                    agent_id: &agent,
                    branch_id: "test",
                };
                let mut run = Run::connect(&url).unwrap();
                run.store.init().unwrap();
                let w = run.store.acquire(scope).unwrap();
                let first = Snapshot::initial(&agent, "test", encoding).unwrap();
                seed_frame(&mut run, w, &first, "reference.init", false);
                let original = serde_json::to_vec(&first.observation).unwrap();
                let selected = model::select(
                    &first,
                    &hash(&serde_json::to_vec(&first).unwrap()),
                    "x",
                    &first.observation,
                    encoding,
                )
                .unwrap();
                let scene = match case {
                    "scene-newline" => [original.as_slice(), b"\n"].concat(),
                    "scene-unknown" => br#"{"sequence":0,"energy":900,"other":true}"#.to_vec(),
                    "scene-order" => br#"{"energy":900,"sequence":0}"#.to_vec(),
                    _ => original,
                };
                run.input(
                    w,
                    "scene.x",
                    if case == "scene-provider" {
                        "unrelated"
                    } else {
                        "scene"
                    },
                    0,
                    &scene,
                )
                .unwrap();
                seed_frame(&mut run, w, &selected, "select.x", case == "outbox");
                let revision = if matches!(case, "result-newline" | "dispatch-newline" | "valid") {
                    let intent = selected.open.as_ref().unwrap();
                    run.store.claim(w, &intent.message_id).unwrap();
                    let receipt = Receipt::expected(intent).unwrap();
                    let payload = serde_json::to_vec(&receipt).unwrap();
                    let mut confirmation = payload.clone();
                    if case == "dispatch-newline" {
                        confirmation.push(b'\n');
                    }
                    run.store
                        .confirm(w, &intent.message_id, &confirmation)
                        .unwrap();
                    let mut result = payload;
                    if case == "result-newline" {
                        result.push(b'\n');
                    }
                    run.input(w, "result.x", "result", receipt.after.sequence, &result)
                        .unwrap();
                    let settled = model::settle(
                        &selected,
                        &hash(&serde_json::to_vec(&selected).unwrap()),
                        &receipt,
                        encoding,
                    )
                    .unwrap();
                    seed_frame(&mut run, w, &settled, "settle.x", false);
                    3
                } else {
                    2
                };
                let frame = run.store.frame(scope, Some(revision)).unwrap().unwrap();
                assert_eq!(frame.digest, digest(&frame.state));
                let valid = case == "valid";
                assert_eq!(
                    run.inspect(scope, Some(revision)).is_ok(),
                    valid,
                    "inspect {case}"
                );
                assert_eq!(
                    run.recompute(scope, revision).is_ok(),
                    valid,
                    "recompute {case}"
                );
                assert_eq!(run.resume(scope).is_ok(), valid, "resume {case}");
                if !valid {
                    assert!(run.step(scope, "fresh", None).is_err(), "step {case}");
                }
                assert_eq!(
                    run.store.frame(scope, None).unwrap().unwrap().revision,
                    revision
                );
            }
        }
    }
    #[test]
    #[ignore = "requires a disposable PostgreSQL 17 Unix socket database"]
    fn writer_acknowledgements_and_producer_ids_match_the_reference_transition() {
        for encoding in [Encoding::LegacyShort, Encoding::Stable] {
            let long = "a".repeat(101);
            for request in [".x", "", long.as_str(), "x"] {
                let url = std::env::var("EMO_TEST_DATABASE_URL").unwrap();
                let agent = format!(
                    "ack-{}-{}",
                    std::process::id(),
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                );
                let scope = Scope {
                    agent_id: &agent,
                    branch_id: "test",
                };
                let mut run = Run::connect(&url).unwrap();
                run.store.init().unwrap();
                let writer = run.store.acquire(scope).unwrap();
                let genesis = Snapshot::initial(&agent, "test", encoding).unwrap();
                seed_frame(&mut run, writer, &genesis, "reference.init", false);
                let hash_of = |s: &Snapshot| hash(&serde_json::to_vec(s).unwrap());
                let mut selected = model::select(
                    &genesis,
                    &hash_of(&genesis),
                    "x",
                    &genesis.observation,
                    encoding,
                )
                .unwrap();
                if request != "x" {
                    assert!(run.step(scope, request, None).is_err());
                    assert!(
                        model::select(
                            &genesis,
                            &hash_of(&genesis),
                            request,
                            &genesis.observation,
                            encoding
                        )
                        .is_err()
                    );
                }
                // A general DAL producer can store these internally matching IDs even if reference-run could not issue them.
                let scene = format!("scene.{request}");
                selected.request = Some(request.into());
                selected.input_ids = vec![scene.clone()];
                let intent = selected.open.as_mut().unwrap();
                intent.request = request.into();
                intent.message_id = format!("action.{request}");
                run.input(
                    writer,
                    &scene,
                    "scene",
                    0,
                    &serde_json::to_vec(&genesis.observation).unwrap(),
                )
                .unwrap();
                seed_frame(
                    &mut run,
                    writer,
                    &selected,
                    &format!("select.{request}"),
                    false,
                );
                if request != "x" {
                    for response in [
                        run.recompute(scope, 2),
                        run.init(scope),
                        run.resume(scope),
                        run.step(scope, "valid", None),
                    ] {
                        assert!(
                            response
                                .unwrap_err()
                                .to_string()
                                .contains("invalid reference ID")
                        );
                    }
                    continue;
                }
                let intent = selected.open.as_ref().unwrap();
                let receipt = Receipt::expected(intent).unwrap();
                let bytes = serde_json::to_vec(&receipt).unwrap();
                run.store.claim(writer, &intent.message_id).unwrap();
                run.store
                    .confirm(writer, &intent.message_id, &bytes)
                    .unwrap();
                run.input(writer, "result.x", "result", 1, &bytes).unwrap();
                let mut settled =
                    model::settle(&selected, &hash_of(&selected), &receipt, encoding).unwrap();
                settled.state_summary["value_state"]["weight_update_count"] = json!(999);
                seed_frame(&mut run, writer, &settled, "settle.x", false);
                assert_eq!(
                    run.inspect(scope, Some(3)).unwrap()["snapshot"]["state_summary"]["value_state"]
                        ["weight_update_count"],
                    999
                );
                for response in [
                    run.recompute(scope, 3),
                    run.init(scope),
                    run.resume(scope),
                    run.step(scope, "fresh", None),
                    run.step(scope, "x", None),
                ] {
                    assert!(
                        response
                            .unwrap_err()
                            .to_string()
                            .contains("recomputed frame digest mismatch")
                    );
                }
                // The single-transition verifier trusts the predecessor; a valid later edge must not authorize acknowledging the corrupted earlier request.
                let later = model::select(
                    &settled,
                    &hash_of(&settled),
                    "later",
                    &settled.observation,
                    encoding,
                )
                .unwrap();
                run.input(
                    writer,
                    "scene.later",
                    "scene",
                    1,
                    &serde_json::to_vec(&settled.observation).unwrap(),
                )
                .unwrap();
                seed_frame(&mut run, writer, &later, "select.later", false);
                assert!(run.recompute(scope, 4).is_ok());
                assert!(
                    run.step(scope, "x", None)
                        .unwrap_err()
                        .to_string()
                        .contains("recomputed frame digest mismatch")
                );
                assert_eq!(run.store.frame(scope, None).unwrap().unwrap().revision, 4);
            }
        }
    }
}
