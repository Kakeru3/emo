//! Independent raw SQL under clock_reader. Scan both branches in lockstep,
//! using the two writer receipts as external pins. No Store writer here.
use super::{
    Branch, CUT, END, FORMAT, branches, controls,
    cycle::State,
    load_model,
    semantics::{self, ContextAt},
    worker::{self, Protocol},
    write::{Ack, JournalAck},
};
use crate::{
    Trial, audit, read,
    state::{id, target},
};
use anyhow::{Context, Result, ensure};
use burn::tensor::Device;
use emo_training_model::{Forward, Profile, RecurrentPass, SavedForward};
use postgres::{Client, IsolationLevel, NoTls, Row, Transaction};
use serde_json::{Value, json};
use std::fs;
use trace_export::sha;

pub fn decode(bytes: &[u8]) -> Result<State> {
    let (state, rest) = postcard::take_from_bytes::<State>(bytes)?;
    ensure!(
        rest.is_empty() && postcard::to_allocvec(&state)? == bytes,
        "noncanonical recurrence snapshot"
    );
    Ok(state)
}

pub fn cut_head(branch: Branch<'_>, s: &State, raw: &[u8], bytes: &[u8]) -> Result<Value> {
    let f = &s.frame;
    let w = &f.workspace;
    let pending = w.pending.as_ref().context("lost self prediction")?;
    let pools = json!(f.latent.pools);
    ensure!(
        f.tick == CUT
            && f.sim_ms == 30100
            && f.format == FORMAT
            && f.plan_sha256 == branch.plan
            && f.input_sha256.as_deref() == Some(sha(raw).as_str())
            && w.source.agent == branch.agent
            && w.source.branch == branch.name
            && w.profile == branch.profile
            && w.source.revision == 302
            && w.source.body.energy == 501
            && w.source.open.as_ref() == Some(&pending.issued.intent)
            && pending.issued.intent.message_id == "action-301"
            && pending.receipt.is_none()
            && pending.issued.forecasts.len() == 3
            && w.source.credits == 1
            && w.episodes.len() == 1
            && w.episodes[0].accepted_result_event == "input-2"
            && s.relevance.applied.len() == 2
            && s.relevance.scope == branch.target()
            && s.request == worker::request(branch, 500)
            && s.result.is_none()
            && pools[0]["count"] == 1
            && pools[1]["count"] == 301,
        "wrong interruption boundary"
    );
    Ok(
        json!({"branch":branch.name,"state_sha256":sha(bytes),"revision":302,"input_sha256":sha(raw),
        "pending":pending,"energy":501,"credits":1,"episodes":w.episodes,"relevance":s.relevance,
        "pool_counts":[1,301],"request":s.request,"claimed_epoch":1}),
    )
}

fn shape(tx: &mut Transaction<'_>, trial: &Trial, end: u32) -> Result<()> {
    let valid:bool=tx.query_one("SELECT current_user='clock_reader' AND current_setting('transaction_read_only')='on'
        AND (SELECT relkind='r' FROM pg_class WHERE oid='emo_store.core_frames'::regclass)
        AND to_regclass('emo_store.frame_storage_registration') IS NULL
        AND NOT EXISTS (SELECT FROM pg_class WHERE relnamespace='emo_store'::regnamespace AND relkind='r' AND
        has_table_privilege(current_user,oid,'INSERT,UPDATE,DELETE,TRUNCATE'))",&[])?.try_get(0)?;
    ensure!(valid, "read-only raw Store required");
    let final_read = end == END;
    let inputs = i64::from(end) + i64::from(final_read);
    let rev = i64::from(end + 1);
    let epoch = 1 + i64::from(final_read);
    let counts:bool=tx.query_one("SELECT
        (SELECT count(*) FROM emo_store.agent_heads)=2
        AND (SELECT count(*) FROM emo_store.agent_heads WHERE agent_id=$1 AND branch_id IN ('one','two')
           AND writer_epoch=$2 AND state_revision=$3)=2
        AND (SELECT count(*) FROM emo_store.core_frames)=2*$3::bigint
        AND (SELECT count(*) FROM emo_store.applied_inputs)=2*$4::bigint
        AND (SELECT count(*) FROM emo_store.input_journal)=2*$4::bigint
        AND (SELECT count(*) FROM emo_store.outbound_messages)=2
        AND (SELECT count(*) FROM emo_store.dispatch_claims)=2
        AND (SELECT count(*) FROM emo_store.dispatch_receipts)=$5
        AND NOT EXISTS(SELECT FROM emo_store.quarantined_inputs)
        AND NOT EXISTS(SELECT FROM emo_store.legacy_dispatch_claims)
        AND NOT EXISTS(SELECT FROM emo_store.dispatch_admissions)",
        &[&trial.agent,&epoch,&rev,&inputs,&(2*i64::from(final_read))])?.try_get(0)?;
    ensure!(counts, "unexpected head or row counts");
    Ok(())
}

fn outbox(tx: &mut Transaction<'_>, trial: &Trial, protocol: Option<&Protocol>) -> Result<()> {
    for (i, b) in branches(trial).into_iter().enumerate() {
        let row=tx.query_one("SELECT o.payload,o.digest,c.claimed_epoch,c.claimed_at IS NOT NULL,
                r.confirmed_epoch,r.evidence
            FROM emo_store.outbound_messages o JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
            LEFT JOIN emo_store.dispatch_receipts r USING(agent_id,branch_id,message_id)
            WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3 AND o.revision=1",
            &[&b.agent,&b.name,&worker::TASK])?;
        let req = serde_json::to_vec(&worker::request(b, 500))?;
        let evidence = protocol
            .map(|p| serde_json::to_vec(&p.workers[i].reply))
            .transpose()?;
        ensure!(
            row.try_get::<_, &[u8]>(0)? == req
                && hex::encode(row.try_get::<_, &[u8]>(1)?) == sha(&req)
                && row.try_get::<_, i64>(2)? == 1
                && row.try_get::<_, bool>(3)?
                && row.try_get::<_, Option<i64>>(4)? == protocol.map(|_| 2)
                && row.try_get::<_, Option<Vec<u8>>>(5)? == evidence
                && protocol.is_none_or(|p| p.workers[i].claim.payload == req),
            "worker outbox chain"
        );
    }
    Ok(())
}

const HISTORY:&str="SELECT f.branch_id,f.writer_epoch,f.commit_id,f.state_bytes,f.state_digest,
    a.position,j.record_id,j.world_id,j.world_epoch,j.world_boot_id,j.source_id,j.source_boot_id,
    j.source_seq,j.ingest_seq,j.received_at IS NOT NULL AS received,j.payload,j.digest
    FROM emo_store.core_frames f LEFT JOIN emo_store.applied_inputs a USING(agent_id,branch_id,revision)
    LEFT JOIN emo_store.input_journal j USING(agent_id,branch_id,record_id)
    WHERE f.agent_id=$1 AND f.revision=$2 ORDER BY f.branch_id,a.position";

fn input<'a>(row: &'a Row, agent: &str, position: i32, ack: &JournalAck) -> Result<&'a [u8]> {
    let payload: &[u8] = row.try_get("payload")?;
    ensure!(
        row.try_get::<_, i32>("position")? == position
            && row.try_get::<_, &str>("record_id")? == ack.record
            && row.try_get::<_, &str>("world_id")? == "synthetic"
            && row.try_get::<_, i64>("world_epoch")? == 1
            && row.try_get::<_, &str>("world_boot_id")? == agent
            && row.try_get::<_, &str>("source_boot_id")? == agent
            && row.try_get::<_, &str>("source_id")? == ack.source
            && row.try_get::<_, i64>("source_seq")? == ack.source_seq
            && row.try_get::<_, i64>("ingest_seq")? == ack.sequence
            && row.try_get::<_, bool>("received")?
            && hex::encode(row.try_get::<_, &[u8]>("digest")?) == ack.payload_sha256
            && sha(payload) == ack.payload_sha256,
        "input origin, order or digest"
    );
    Ok(payload)
}

#[derive(Default)]
struct Totals {
    passes: usize,
    feedback: usize,
    max_slots: usize,
    coordinates: usize,
    updated: [usize; 3],
    impulses: [usize; 4],
    predictions: Vec<Value>,
    energies: Vec<i32>,
    body_updates: usize,
    model_rows: usize,
    worker_seq: Option<i64>,
}

impl Totals {
    fn count(&mut self, s: &State) -> Result<()> {
        let f = &s.frame;
        let w = &f.workspace;
        if f.tick > 0 {
            self.passes += w.passes.len();
            self.coordinates += f.latent.h.iter().map(Vec::len).sum::<usize>();
            for (n, c) in self.updated.iter_mut().zip(&f.clocks) {
                *n += usize::from(c.updated);
            }
            for delivery in &s.update.as_ref().context("missing update")?.deliveries {
                let recall = matches!(
                    delivery.event,
                    emo_workspace_core::appraisal::Event::Recalled { .. }
                );
                self.impulses[usize::from(delivery.duplicate) * 2 + usize::from(recall)] += 1;
            }
        }
        for pass in &w.passes {
            self.max_slots = self.max_slots.max(pass.slots.len());
        }
        self.feedback += w.feedback.len();
        if let Some(receipt) = &w.source.receipt {
            self.energies.push(receipt.after.energy);
        }
        self.body_updates += usize::from(s.mask.is_some());
        self.model_rows += usize::from(f.row.is_some());
        if matches!(f.tick, 301 | 601) {
            let pass = w.passes.last().context("empty workspace")?;
            let prediction = &pass.uses[2];
            let action = &pass.uses[3];
            self.predictions.push(json!({"tick":f.tick,"memory_pass1":w.passes[0].uses[1].output_ref,
                "prediction":w.blobs[&prediction.output_ref]["next_energy_if_recalled_effect_repeats"],
                "prediction_use":prediction,"action_use":action,"recommendation":w.recommendation,
                "selected":w.source.open.as_ref().map(|i|&i.selected)}));
        }
        Ok(())
    }

    fn summary(&self, s: &State) -> Result<Value> {
        let f = &s.frame;
        let w = &f.workspace;
        let passes = if w.profile == emo_workspace_core::Profile::OnePass {
            1
        } else {
            2
        };
        ensure!(
            self.passes == 602 * passes
                && self.feedback == 6
                && self.max_slots == passes + 1
                && self.coordinates == 1_232_896
                && self.updated == [602, 60, 1]
                && self.body_updates == 602
                && self.model_rows == 602
                && self.energies == [501, 502, 503]
                && self.impulses == [3, 2, 1, 1]
                && self.worker_seq.is_some()
                && w.episodes.len() == 3
                && w.pending.as_ref().is_some_and(|p| p.receipt.is_some()),
            "incomplete totals"
        );
        Ok(
            json!({"branch":w.source.branch,"profile":w.profile,"revisions":f.tick+1,"sim_ms":f.sim_ms,
            "observations":f.tick,"journal":f.tick+1,"applied":f.tick+1,"passes":self.passes,"birth_passes":passes,
            "energy_after_receipt":self.energies,"body_updates":self.body_updates,"model_rows":self.model_rows,
            "max_slots":self.max_slots,"latent_updates":self.updated,"latent_coordinates":self.coordinates,
            "comparisons":s.history.comparisons,"results":s.history.results,"horizon_checks":self.feedback,
            "predictions":self.predictions,"episodes":w.episodes,"pending":w.pending,
            "observed_impulses":self.impulses[0],"recall_impulses":self.impulses[1],
            "duplicate_observations":self.impulses[2],"duplicate_recalls":self.impulses[3],
            "relevance":s.relevance,"body":s.body,"value_state":f.core.ledger().state(),
            "significance":f.core.significance(&target()),"worker":{"ingest_seq":self.worker_seq,
                "birth_claims":1,"results":1,"duplicates":1,"assessment":s.result,"adopted":0}}),
        )
    }
}

type Loaded<'r> = (State, Option<&'r [u8]>, Option<emo_training_data::Row>);

struct Scan<'a> {
    trial: &'a Trial,
    initial: u32,
    final_phase: Option<(&'a Protocol, u32)>,
    acks: Vec<Ack>,
    last_seq: i64,
    last_ns: u64,
    totals: [Totals; 2],
    controls: Vec<Value>,
}

impl<'a> Scan<'a> {
    fn new(
        trial: &'a Trial,
        initial: u32,
        final_phase: Option<(&'a Protocol, u32)>,
    ) -> Result<Self> {
        let mut acks = Vec::new();
        for epoch in 1..=1 + usize::from(final_phase.is_some()) {
            let log = fs::read(trial.dir.join(format!("writer-{epoch}.jsonl")))?;
            let phase = serde_json::Deserializer::from_slice(&log)
                .into_iter::<Ack>()
                .collect::<serde_json::Result<Vec<_>>>()?;
            ensure!(
                phase.len() == if epoch == 1 { 604 } else { 602 },
                "incomplete ACK log"
            );
            acks.extend(phase);
        }
        Ok(Self {
            trial,
            initial,
            final_phase,
            acks,
            last_seq: 0,
            last_ns: 0,
            totals: Default::default(),
            controls: vec![],
        })
    }

    fn check_ack(&mut self, t: u32, i: usize, b: Branch<'_>) -> Result<()> {
        let a = &self.acks[t as usize * 2 + i];
        let second = t > CUT;
        let epoch = 1 + i64::from(second);
        let expected_pid = if second {
            self.final_phase.context("absent continuation")?.1
        } else {
            self.initial
        };
        ensure!(
            a.branch == b.name
                && a.pid == expected_pid
                && a.tick == t
                && a.revision == i64::from(t + 1)
                && a.epoch == epoch
                && a.journal.len() == usize::from(t > 0) + usize::from(matches!(t, 302 | 303))
                && self.last_ns <= a.begin_ns,
            "writer receipt"
        );
        let mut last = a.begin_ns;
        for (pos, j) in a.journal.iter().enumerate() {
            ensure!(last <= j.acknowledged_ns, "input ACK order");
            last = j.acknowledged_ns;
            if pos == 0 {
                ensure!(
                    j.record == id(t)
                        && j.source == "energy"
                        && j.source_seq == i64::from(t)
                        && !j.duplicate,
                    "observation ACK"
                );
            } else {
                ensure!(
                    j.record == worker::RESULT
                        && j.source == worker::VERSION
                        && j.source_seq == 1
                        && j.duplicate == (t == 303),
                    "worker ACK"
                );
                if t == 302 {
                    self.totals[i].worker_seq = Some(j.sequence);
                }
                ensure!(
                    Some(j.sequence) == self.totals[i].worker_seq,
                    "different redelivery ACK"
                );
            }
            if !j.duplicate {
                ensure!(j.sequence > self.last_seq, "global journal order");
                self.last_seq = j.sequence;
            }
        }
        ensure!(
            [last, a.compute_ns, a.commit_ns, a.ack_ns].is_sorted(),
            "state ACK order"
        );
        self.last_ns = a.ack_ns;
        Ok(())
    }

    fn load<'r>(
        &mut self,
        t: u32,
        i: usize,
        b: Branch<'_>,
        rows: &'r [Row],
        prev: Option<&State>,
    ) -> Result<Loaded<'r>> {
        self.check_ack(t, i, b)?;
        let index = t as usize * 2 + i;
        let ack = &self.acks[index];
        let row = &rows[0];
        let raw: &[u8] = row.try_get("state_bytes")?;
        ensure!(
            row.try_get::<_, &str>("branch_id")? == b.name
                && row.try_get::<_, i64>("writer_epoch")? == ack.epoch
                && row.try_get::<_, &str>("commit_id")? == format!("rev-{}", t + 1)
                && hex::encode(row.try_get::<_, &[u8]>("state_digest")?) == ack.state_sha256
                && sha(raw) == ack.state_sha256,
            "raw frame pin"
        );
        let payload = if t == 0 {
            ensure!(
                row.try_get::<_, Option<i32>>("position")?.is_none(),
                "birth applied input"
            );
            None
        } else {
            Some(input(row, b.agent, 0, &ack.journal[0])?)
        };
        let response = self.final_phase.map(|(p, _)| &p.workers[i].reply);
        if t == 302 {
            ensure!(
                rows[1].try_get::<_, &str>("branch_id")? == b.name
                    && input(&rows[1], b.agent, 1, &ack.journal[1])?
                        == serde_json::to_vec(response.context("reply")?)?,
                "worker result authority"
            );
        }
        if t == 303 {
            ensure!(
                self.acks[index - 2].journal[1].payload_sha256 == ack.journal[1].payload_sha256,
                "worker redelivery changed"
            );
        }
        let s = decode(raw)?;
        let parent = (t > 0).then(|| self.acks[index - 2].state_sha256.as_str());
        let context = ContextAt {
            scope: b,
            t,
            prev,
            parent,
            payload,
            response,
        };
        let row = context.check(&s)?;
        audit::held(&s.frame, prev.map(|p| &p.frame))?;
        if self.final_phase.is_some() && i == 1 {
            controls::state(&context, raw, &mut self.controls)?;
        }
        self.totals[i].count(&s)?;
        Ok((s, payload, row))
    }

    fn scan(mut self, url: &str) -> Result<Value> {
        let trial = self.trial;
        let final_read = self.final_phase.is_some();
        let end = if final_read { END } else { CUT };
        let mut client = Client::connect(url, NoTls)?;
        let mut tx = client
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        shape(&mut tx, trial, end)?;
        outbox(&mut tx, trial, self.final_phase.map(|p| p.0))?;
        if let Some((protocol, resumed)) = self.final_phase {
            protocol.check(branches(trial))?;
            let resume = read(&trial.dir, "resume.json")?;
            let ready = resume["ready_ns"].as_u64().context("resume time")?;
            for x in &protocol.workers {
                ensure!(
                    resumed != x.ready.pid
                        && self.acks[1].ack_ns <= x.claim.claimed_ns
                        && protocol.start_ns <= self.acks[2].begin_ns
                        && self.acks[603].ack_ns <= protocol.exited_ns
                        && x.joined_ns <= ready
                        && ready <= self.acks[604].begin_ns,
                    "writer / worker order"
                );
            }
            controls::protocol(branches(trial), protocol, &mut self.controls)?;
        }
        let device = Device::flex();
        let model = final_read.then(|| load_model(&device)).transpose()?;
        let mut control = model.as_ref().map(|m| {
            (
                Forward::new(Profile::Full, &device),
                RecurrentPass::inference(m, &device),
            )
        });
        let history = tx.prepare(HISTORY)?;
        let [a, b] = branches(trial);
        let mut previous = [None, None];
        let mut heads = Vec::new();
        for t in 0..=end {
            let rows = tx.query(&history, &[&trial.agent, &i64::from(t + 1)])?;
            let width = 1 + usize::from(t == 302);
            ensure!(
                rows.len() == 2 * width,
                "missing or duplicate input application"
            );
            let (one, left, row) = self
                .load(t, 0, a, &rows[..width], previous[0].as_ref())
                .with_context(|| format!("one tick {t}"))?;
            let (two, right, other) = self
                .load(t, 1, b, &rows[width..], previous[1].as_ref())
                .with_context(|| format!("two tick {t}"))?;
            ensure!(
                left == right && row == other,
                "different observations or independent rows at {t}"
            );
            semantics::compare(&one, &two)?;
            if let Some((forward, pass)) = &mut control {
                if let Some(row) = row {
                    forward.step(pass, &row);
                }
                let expected = forward.save();
                for (branch, s) in [(a, &one), (b, &two)] {
                    compare_latent(&expected, &s.frame.latent)
                        .with_context(|| format!("{} tick {t}", branch.name))?;
                }
            }
            if t == CUT {
                for (scope, s, raw) in [(a, &one, left), (b, &two, right)] {
                    heads.push(cut_head(
                        scope,
                        s,
                        raw.context("cut input")?,
                        &postcard::to_allocvec(s)?,
                    )?);
                }
            }
            previous = [Some(one), Some(two)];
        }
        tx.commit()?;
        if !final_read {
            return Ok(json!(heads));
        }
        ensure!(
            read(&trial.dir, "boundary.json")?["heads"] == json!(heads),
            "cut history changed"
        );
        let summaries = self
            .totals
            .iter()
            .zip(previous)
            .map(|(totals, state)| totals.summary(&state.context("last frame")?))
            .collect::<Result<Vec<_>>>()?;
        ensure!(self.controls.len() == 24, "missing control");
        let protocol = self.final_phase.context("missing protocol")?.0;
        let overlap=protocol.workers.each_ref().map(|x|{
            let count=self.acks.iter().filter(|a| a.tick>0 && x.ready.received_ns <= a.begin_ns &&
                a.ack_ns <= x.stopped.checked_ns).count();
            json!({"worker_pid":x.ready.pid,"received_ns":x.ready.received_ns,
                "first_begin_ns":self.acks[2].begin_ns,"last_pre_restart_ack_ns":self.acks[603].ack_ns,
                "stopped_probe":x.stopped,"post_restart_probe":x.restarted,"release_ns":x.release.sent_ns,
                "result_ns":x.reply.returned_ns,"commits_while_held_across_branches":count})
        });
        ensure!(
            overlap
                .iter()
                .all(|o| o["commits_while_held_across_branches"] == 2 * CUT),
            "worker overlap"
        );
        Ok(
            json!({"reader":"clock_reader","read_only":true,"raw":true,"branches":summaries,
            "worker_overlap":overlap,
            "identical_observations":end,"worker_waits_in_cycles":0,"control":{"id":format!("{}-continuous",trial.agent),
            "in_primary_counts":false,"steps":end,"versions_compared_per_branch":end+1,"saved_forward":"exact"},
            "controls_run":self.controls.len(),"controls":self.controls}),
        )
    }
}

pub fn compare_latent(expected: &SavedForward, state: &SavedForward) -> Result<()> {
    let left = postcard::to_allocvec(expected)?;
    let right = postcard::to_allocvec(state)?;
    if left != right {
        let changed = left.iter().zip(&right).filter(|(a, b)| a != b).count()
            + left.len().abs_diff(right.len());
        let offset = left
            .iter()
            .zip(&right)
            .position(|(a, b)| a != b)
            .unwrap_or(left.len().min(right.len()));
        anyhow::bail!(
            "latent or pool mismatch at byte {offset}, {changed} bytes differ, expected {}, got {}",
            sha(&left),
            sha(&right)
        );
    }
    Ok(())
}

pub fn boundary(trial: &Trial, url: &str, pid: u32) -> Result<Value> {
    Scan::new(trial, pid, None)?.scan(url)
}
pub fn verify(trial: &Trial, url: &str, protocol: &Protocol, resumed: u32) -> Result<Value> {
    Scan::new(trial, protocol.initial_writer, Some((protocol, resumed)))?.scan(url)
}
