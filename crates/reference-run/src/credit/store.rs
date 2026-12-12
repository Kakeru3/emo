//! Single-writer, append-only boundary. Recovery recomputes the entire prefix
//! against immutable inputs and effects before using the actual saved bytes.
use super::*;
use crate::{Run, model::hash};
use persistence::{Commit, Delivery, Frame, Message, Scope as DbScope, Source, Writer, digest};
use postgres::Client;

fn scope(s: &head::Scope) -> DbScope<'_> {
    DbScope {
        agent_id: &s.agent,
        branch_id: &s.branch,
    }
}

// Do not trust a supplied label, dispatch claim, or an expected receipt by
// itself. Require a matching receipt from the independent world transaction.
fn witness(run: &mut Run, i: &Intent, confirm: Option<Writer>) -> Result<Receipt> {
    let s = DbScope {
        agent_id: &i.agent,
        branch_id: &i.branch,
    };
    let row=run.sources.query_one(
        "SELECT o.payload,o.digest,o.revision,c.claimed_epoch,f.writer_epoch,
        r.sequence,r.evidence,d.evidence FROM emo_store.outbound_messages o
        JOIN emo_store.core_frames f USING(agent_id,branch_id,revision)
        JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
        LEFT JOIN emo_store.dispatch_receipts d USING(agent_id,branch_id,message_id)
        JOIN emo_reference_world.receipts r ON (r.agent,r.branch,r.action_id)=(o.agent_id,o.branch_id,o.message_id)
        WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3",
        &[&i.agent,&i.branch,&i.message_id])?;
    let bytes = run
        .world
        .receipt(s, &i.message_id)?
        .ok_or("world receipt unavailable")?;
    let receipt = check_receipt(i, &bytes)?;
    ensure(
        row.get::<_, &[u8]>(0) == serde_json::to_vec(i)?
            && row.get::<_, &[u8]>(1) == digest(row.get(0))
            && row.get::<_, i64>(2) == i.revision
            && row.get::<_, i64>(3) == row.get::<_, i64>(4)
            && row.get::<_, i64>(5) == receipt.after.sequence
            && row.get::<_, &[u8]>(6) == bytes,
        "inconsistent world receipt or claim",
    )?;
    match (row.get::<_, Option<&[u8]>>(7), confirm) {
        (Some(saved), _) => ensure(saved == bytes, "confirmation differs from observed receipt")?,
        (None, Some(writer)) => run.store.confirm(writer, &i.message_id, &bytes)?,
        _ => return Err("missing prior confirmation".into()),
    }
    Ok(receipt)
}

// Pin both actions from two independent, ordinary T06 histories. Check every
// predecessor rather than trusting a projection or merely a snapshot digest.
fn archive(run: &mut Run, setup: &head::Setup) -> Result<Vec<Event>> {
    let mut events = vec![];
    for role in [Role::Replay, Role::Heldout] {
        let s = scope(setup.scope(role));
        ensure(
            run.store.committed_revision(s, "reference.init")? == Some(1),
            "archive must be an ordinary reference history",
        )?;
        for revision in 1..=43 {
            run.recompute(s, revision)?;
            if revision % 2 == 1 {
                continue;
            }
            let issued = run
                .store
                .frame(s, Some(revision))?
                .ok_or("missing selection")?;
            let settled = run
                .store
                .frame(s, Some(revision + 1))?
                .ok_or("missing settlement")?;
            let i = crate::read_snapshot(&issued, s)?
                .open
                .ok_or("missing archive intent")?;
            let receipt = witness(run, &i, None)?;
            if matches!(revision, 2 | 42) {
                let selected = selection(&i, revision as u64, hex::encode(issued.digest))?;
                let result = observed(&selected, &receipt, hex::encode(settled.digest))?;
                events.push(Event::Issue { role, selected });
                events.push(Event::Observe { role, result });
            }
        }
    }
    Ok(events)
}
fn stream(revision: i64) -> Source<'static> {
    Source {
        world_id: "credit-world",
        world_epoch: 1,
        world_boot_id: "v1",
        source_id: "credit-sample",
        source_boot_id: "v1",
        source_seq: revision,
    }
}
fn verify_input(run: &mut Run, s: DbScope, snapshot: &Snapshot, bytes: &[u8]) -> Result<()> {
    let row = run.sources.query_one(
        "SELECT payload,digest FROM emo_store.input_journal
        WHERE agent_id=$1 AND branch_id=$2 AND record_id=$3 AND source_seq=$4
        AND world_id='credit-world' AND world_epoch=1 AND world_boot_id='v1'
        AND source_id='credit-sample' AND source_boot_id='v1'",
        &[
            &s.agent_id,
            &s.branch_id,
            &snapshot.input_id,
            &snapshot.revision,
        ],
    )?;
    ensure(
        row.get::<_, &[u8]>(0) == bytes
            && row.get::<_, &[u8]>(1) == digest(bytes)
            && snapshot.input_sha256 == hash(bytes),
        "wrong credit source",
    )
}
fn ingest(run: &mut Run, w: Writer, snap: &Snapshot, bytes: &[u8]) -> Result<()> {
    ensure(
        run.store
            .pending_inputs(w.scope)?
            .iter()
            .all(|(_, id)| *id == snap.input_id),
        "different pending credit input",
    )?;
    run.store
        .ingest(w, &snap.input_id, stream(snap.revision), bytes)?;
    verify_input(run, w.scope, snap, bytes)
}
fn intent(s: &Snapshot) -> Option<&Intent> {
    s.latest
        .as_ref()
        .map(|x| &x.intent)
        .filter(|i| i.revision == s.revision)
}
fn publish(run: &mut Run, w: Writer, snap: &Snapshot) -> Result<Frame> {
    let bytes = serde_json::to_vec(snap)?;
    let action = intent(snap).map(serde_json::to_vec).transpose()?;
    let messages: Vec<_> = intent(snap)
        .into_iter()
        .zip(action.as_deref())
        .map(|(i, payload)| Message {
            id: &i.message_id,
            payload,
        })
        .collect();
    run.store.commit(
        w,
        Commit {
            id: &format!("credit.{}", snap.revision),
            expected_revision: snap.revision - 1,
            state: &bytes,
            digest: digest(&bytes),
            inputs: &[&snap.input_id],
            messages: &messages,
        },
    )?;
    let f = run
        .store
        .frame(w.scope, None)?
        .ok_or("commit unavailable")?;
    ensure(
        f.state == bytes && f.writer_epoch == w.epoch,
        "different committed frame",
    )?;
    Ok(f)
}
fn restored(
    run: &mut Run,
    s: DbScope,
    f: &Frame,
    expected: &Snapshot,
    bytes: &[u8],
) -> Result<Snapshot> {
    verify_input(run, s, expected, bytes)?;
    ensure(
        f.revision == expected.revision
            && f.commit_id == format!("credit.{}", f.revision)
            && f.inputs.iter().eq([&expected.input_id])
            && f.message_ids
                .iter()
                .eq(intent(expected).map(|i| &i.message_id))
            && serde_json::to_vec(expected)? == f.state,
        "credit frame recomputation mismatch",
    )?;
    if let Some(i) = intent(expected) {
        let row = run.sources.query_one(
            "SELECT payload,digest FROM emo_store.outbound_messages
            WHERE agent_id=$1 AND branch_id=$2 AND message_id=$3 AND revision=$4",
            &[&s.agent_id, &s.branch_id, &i.message_id, &i.revision],
        )?;
        ensure(
            row.get::<_, &[u8]>(0) == serde_json::to_vec(i)?
                && row.get::<_, &[u8]>(1) == digest(row.get(0)),
            "outbox mismatch",
        )?;
    }
    let state: Snapshot = serde_json::from_slice(&f.state)?;
    state.core()?;
    Ok(state)
}

pub struct Resident<'a> {
    run: Run,
    _guard: Client,
    writer: Writer<'a>,
    profile: &'a Profile,
    state: Snapshot,
    frame: Frame,
    // Coordinator's world cursor. A censored receipt does not become
    // observed evidence merely because the coordinator verifies delivery.
    world: Observation,
}
impl<'a> Resident<'a> {
    /// Enroll once or validate and recover an existing experiment. The caller
    /// supplies the original frozen profile, never a schedule from the DB.
    pub fn open(url: &str, profile: &'a Profile) -> Result<Self> {
        profile.validate()?;
        let mut run = Run::connect(url)?;
        let s = scope(&profile.setup.fresh);
        let guard = run.writer_guard(s)?;
        run.store.init()?;
        let tip = run.store.frame(s, None)?;
        let max: Option<i64> = run
            .sources
            .query_one(
                "SELECT max(revision) FROM emo_store.core_frames
            WHERE agent_id=$1 AND branch_id=$2",
                &[&s.agent_id, &s.branch_id],
            )?
            .get(0);
        ensure(
            max == tip.as_ref().map(|f| f.revision),
            "credit head rolled back",
        )?;
        let archive = archive(&mut run, &profile.setup)?;
        let (genesis, enrollment) = Snapshot::init(profile, archive)?;
        let (writer, frame, state) = if tip.is_some() {
            let first = run.store.frame(s, Some(1))?.ok_or("missing enrollment")?;
            let state = restored(&mut run, s, &first, &genesis, &enrollment)?;
            (run.store.acquire(s)?, first, state)
        } else {
            let pending = run.store.pending_inputs(s)?;
            ensure(
                pending.iter().all(|(_, id)| id == &genesis.input_id),
                "foreign profile enrollment",
            )?;
            let register =
                run.world
                    .begin_genesis(s, profile.initial_energy, !pending.is_empty())?;
            let w = run.store.acquire(s)?;
            run.store
                .ingest(w, &genesis.input_id, stream(1), &enrollment)?;
            register.commit()?;
            verify_input(&mut run, s, &genesis, &enrollment)?;
            let first = publish(&mut run, w, &genesis)?;
            (w, first, genesis)
        };
        let mut resident = Self {
            run,
            _guard: guard,
            writer,
            profile,
            state,
            frame,
            world: Observation {
                sequence: 0,
                energy: profile.initial_energy,
            },
        };
        if let Some(last) = tip {
            for rev in 2..=last.revision {
                let saved = resident
                    .run
                    .store
                    .frame(s, Some(rev))?
                    .ok_or("missing credit predecessor")?;
                let (expected, input, world) = resident.build(false)?;
                resident.state = restored(
                    &mut resident.run,
                    s,
                    &saved,
                    &expected,
                    &serde_json::to_vec(&input)?,
                )?;
                resident.world = world;
                resident.frame = saved;
            }
        }
        let mut observed = resident.world.clone();
        if resident.state.open {
            let i = &resident
                .state
                .latest
                .as_ref()
                .ok_or("missing open action")?
                .intent;
            let d = resident
                .run
                .store
                .outbox(s, Some(&i.message_id))?
                .pop()
                .ok_or("missing intent")?;
            if let Some(bytes) = resident.run.world.receipt(s, &i.message_id)? {
                ensure(
                    d.delivery != Delivery::Pending && d.evidence.is_none_or(|e| e == bytes),
                    "invalid pending effect",
                )?;
                observed = check_receipt(i, &bytes)?.after;
            } else {
                ensure(
                    d.delivery != Delivery::Confirmed,
                    "missing confirmed effect",
                )?;
            }
        }
        ensure(
            resident.run.world.observe(s)? == observed,
            "world register differs from saved lineage",
        )?;
        if !resident.run.store.pending_inputs(s)?.is_empty() {
            let (next, input, _) = resident.build(false)?;
            verify_input(&mut resident.run, s, &next, &serde_json::to_vec(&input)?)?;
            ensure(
                resident
                    .run
                    .store
                    .pending_inputs(s)?
                    .iter()
                    .map(|(_, x)| x)
                    .eq([&next.input_id]),
                "different pending input",
            )?;
        }
        Ok(resident)
    }
    pub fn frame(&self) -> &Frame {
        &self.frame
    }
    pub fn snapshot(&self) -> &Snapshot {
        &self.state
    }
    pub fn complete(&self) -> bool {
        self.frame.revision as usize > self.profile.schedule.len()
    }
    fn build(&mut self, live: bool) -> Result<(Snapshot, Sample, Observation)> {
        use Step::*;
        let revision = self.frame.revision;
        let (time, step) = *self
            .profile
            .schedule
            .get((revision - 1) as usize)
            .ok_or("experiment complete")?;
        let mut world = self.world.clone();
        let mut id = format!("sample.{}.{}", self.profile.prefix, revision + 1);
        let evidence = match step {
            Select { .. } => {
                if live {
                    ensure(
                        self.run.world.observe(self.writer.scope)? == world,
                        "scene changed",
                    )?;
                }
                Evidence::Scene(world.clone())
            }
            Unknown => Evidence::Gap(head::Mask::Unknown),
            Advance => Evidence::Clock,
            Hear | SelfReport | Infer | Recall | Imagine => {
                let (provenance, text) = match step {
                    Hear => (
                        Provenance::Observed,
                        "Peer said: we finished the work together.",
                    ),
                    SelfReport => (Provenance::SelfReport, "I completed it."),
                    Infer => (Provenance::Inferred, "Peer seems pleased."),
                    Recall => (Provenance::Recalled, "I remember completing it."),
                    _ => (Provenance::Simulated, "Imagine completing it."),
                };
                Evidence::Statement {
                    provenance,
                    text: text.into(),
                }
            }
            Receive(_) | Reconsider | Alias | Activity => {
                let issue = self.state.latest.as_ref().ok_or("no issued action")?;
                let i = &issue.intent;
                let receipt = witness(
                    &mut self.run,
                    i,
                    (live && matches!(step, Receive(_))).then_some(self.writer),
                )?;
                if matches!(step, Receive(_)) {
                    ensure(world == i.observation, "precondition changed")?;
                    world = receipt.after.clone();
                    id = format!("result.{}", i.request);
                } else if step == Activity {
                    // The immutable dispatcher confirmation, read only after
                    // it has already been accepted, supplies a second event.
                    id = format!("accept.{}", i.request);
                }
                match step {
                    Receive(Reading::Missing) => Evidence::Gap(head::Mask::Censored),
                    Receive(Reading::NoCause) => Evidence::Unlinked {
                        before: i.observation.clone(),
                        after: receipt.after,
                    },
                    _ => Evidence::World(receipt),
                }
            }
        };
        let input = Sample {
            id,
            time,
            step,
            evidence,
        };
        let state = self
            .state
            .cycle(self.profile, hex::encode(self.frame.digest), &input)?;
        Ok((state, input, world))
    }
    /// Ingest once, leaving an unapplied input until commit succeeds. Dropping
    /// this handle lets a later writer repeat the same verified preparation.
    pub fn prepare(&mut self) -> Result<Prepared<'_, 'a>> {
        let (next, input, world) = self.build(true)?;
        ingest(
            &mut self.run,
            self.writer,
            &next,
            &serde_json::to_vec(&input)?,
        )?;
        Ok(Prepared {
            resident: self,
            next,
            world,
        })
    }
}
pub struct Prepared<'r, 'a> {
    resident: &'r mut Resident<'a>,
    next: Snapshot,
    world: Observation,
}
impl<'r, 'a> Prepared<'r, 'a> {
    pub fn snapshot(&self) -> &Snapshot {
        &self.next
    }
    /// Claim only a newly published action in the same writer epoch.
    pub fn commit(self) -> Result<Option<Claim<'r, 'a>>> {
        let r = self.resident;
        r.frame = publish(&mut r.run, r.writer, &self.next)?;
        r.state = self.next;
        r.world = self.world;
        if let Some(i) = intent(&r.state) {
            let bytes = r.run.store.claim(r.writer, &i.message_id)?;
            ensure(bytes == serde_json::to_vec(i)?, "claimed bytes mismatch")?;
            Ok(Some(Claim { resident: r, bytes }))
        } else {
            Ok(None)
        }
    }
}
/// Non-cloneable one-use authority. Reopening the branch can only retrieve
/// evidence, never a new authority for a historical UNKNOWN.
pub struct Claim<'r, 'a> {
    resident: &'r mut Resident<'a>,
    bytes: Vec<u8>,
}
impl Claim<'_, '_> {
    pub fn apply(self) -> Result<()> {
        self.resident
            .run
            .world
            .apply_claimed(self.resident.writer.scope, &self.bytes)
    }
}
