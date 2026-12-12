//! Narrow, offline decoder for the v1 continuous HUD capture. No model or database.
use super::*;
use serde::{Deserialize, Serialize};

// continuous-hud-v1.md and the complete canonical T09r identity object (including
// architecture, weights, file, projection, encoder schema, rates and qualification).
const REG: &str = "537ee501646e5c423d9ff65281b12e250bcdbd76baa7d0b03ce60eedf0015790";
const MODEL: &str = "d96b3364bde32df175f1061acabf67e24f21eef9a0ce3fb96df5631f1fe83bf4";
pub(super) const PERIOD: [i64; 3] = [1, 10, 600];
const DIM: [usize; 3] = [512, 1024, 512];
const ACTOR: &str = "HudResident";
const LIMIT: i64 = 620;

type Carrier = (i64, i64, f32, u32, f32);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Timing {
    pub capture_ms: i64,
    pub ecs_acquired_ms: i64,
    pub wake_ms: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sample {
    format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing: Option<Timing>,
    pub tick: i64,
    pub sample_id: String,
    scope: String,
    epoch: i64,
    world_incarnation: String,
    host_boot: String,
    actor: String,
    uuid: String,
    session: String,
    entity: i32,
    login_packet: i64,
    generation: i64,
    living: bool,
    survival: bool,
    own_hp: (i64, f32),
    pub origin_ms: i64,
    pub capture_ms: i64,
    pub watermark: i64,
    pub carrier: Carrier,
    pub new_carriers: Vec<Carrier>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    position: i64,
    record_id: String,
    world_id: String,
    world_epoch: i64,
    world_boot_id: String,
    source_id: String,
    source_boot_id: String,
    source_seq: i64,
    ingest_seq: i64,
    received_unix_us: i64,
    payload_length: usize,
    sha256: String,
}

impl Sample {
    fn check(&self, branch: &str, tick: i64, prior: Option<&Self>) -> Result<()> {
        let due = self
            .origin_ms
            .checked_add(100 * tick)
            .context("invalid sample origin")?;
        ensure!(
            self.format == "ordinary.hud.cycle.v1"
                && self.scope == branch
                && self.epoch == 1
                && self.tick == tick
                && self.sample_id == format!("hud.{tick}")
                && self.actor == ACTOR
                && self.uuid.len() == 36
                && self.host_boot.len() == 36
                && !self.world_incarnation.is_empty()
                && self.session.starts_with("azalea.")
                && self.generation == 1
                && self.living
                && self.survival
                && self.login_packet > 0
                && (self.login_packet..=self.watermark).contains(&self.own_hp.0)
                && self.own_hp.1.is_finite()
                && self.own_hp.1 > 0.
                && self.origin_ms >= 0
                && (0..100).contains(&(self.capture_ms.checked_sub(due).context("invalid clock")?)),
            "invalid personal sample, epoch or sampling cell"
        );
        if let Some(t) = &self.timing {
            ensure!(
                due <= t.wake_ms
                    && t.wake_ms <= t.ecs_acquired_ms
                    && t.ecs_acquired_ms <= t.capture_ms
                    && t.capture_ms == self.capture_ms,
                "invalid capture timing"
            );
        }
        ensure!(
            self.new_carriers.len() <= 256
                && std::iter::once(&self.carrier)
                    .chain(&self.new_carriers)
                    .all(|c| (self.login_packet..=self.watermark).contains(&c.0)
                        && (0..=self.capture_ms).contains(&c.1)
                        && c.2.is_finite()
                        && c.2 > 0.
                        && c.3 <= 20
                        && (0.0..=20.).contains(&c.4))
                && self
                    .new_carriers
                    .windows(2)
                    .all(|w| w[0].0 < w[1].0 && w[0].1 <= w[1].1),
            "invalid HUD carrier"
        );
        if let Some(p) = prior {
            ensure!(
                self.entity == p.entity
                    && self.uuid == p.uuid
                    && self.host_boot == p.host_boot
                    && self.session == p.session
                    && self.login_packet == p.login_packet
                    && self.world_incarnation == p.world_incarnation
                    && self.origin_ms == p.origin_ms
                    && self.watermark >= p.watermark
                    && self
                        .new_carriers
                        .iter()
                        .all(|c| c.0 > p.watermark && c.1 >= p.capture_ms)
                    && self.new_carriers.last().unwrap_or(&p.carrier) == &self.carrier,
                "discontinuous personal identity or packet history"
            );
        } else {
            ensure!(
                self.new_carriers.as_slice() == [self.carrier],
                "missing initial carrier"
            );
        }
        Ok(())
    }

    fn input(&self, refs: &str, state: &Value) -> Result<Input> {
        let [input]: [Input; 1] = serde_json::from_str(refs)?;
        let wire = self.wire()?;
        ensure!(
            input.position == 0
                && input.record_id == self.sample_id
                && input.world_id == self.scope
                && input.world_epoch == self.epoch
                && input.world_boot_id == sha(self.world_incarnation.as_bytes())
                && input.source_id == "ordinary.hud.samples"
                && input.source_boot_id == self.session
                && input.source_seq == self.tick
                && input.ingest_seq == self.tick
                && input.received_unix_us > 0
                && state["source_id"] == self.sample_id
                && state["source_sha256"] == input.sha256
                && input.payload_length == wire.len()
                && sha(&wire) == input.sha256,
            "applied input disagrees with stored sample"
        );
        Ok(input)
    }

    // The capture process preserves insertion order (hud_player::timed_capture).
    // Snapshot.previous instead puts the optional timing block second, sorted.
    fn wire(&self) -> Result<Vec<u8>> {
        use serde::{Serializer, ser::SerializeMap};
        #[derive(Serialize)]
        struct WireTiming {
            wake_ms: i64,
            ecs_acquired_ms: i64,
            capture_ms: i64,
        }
        let mut wire = Vec::new();
        let mut serializer = serde_json::Serializer::new(&mut wire);
        let mut map = serializer.serialize_map(None)?;
        macro_rules! fields {
            ($($field:ident),*)=>{$(map.serialize_entry(stringify!($field),&self.$field)?;)*};
        }
        fields!(
            format,
            tick,
            sample_id,
            scope,
            epoch,
            world_incarnation,
            host_boot,
            actor,
            uuid,
            session,
            entity,
            login_packet,
            generation,
            living,
            survival,
            own_hp,
            origin_ms,
            capture_ms,
            watermark,
            carrier,
            new_carriers
        );
        if let Some(t) = &self.timing {
            map.serialize_entry(
                "timing",
                &WireTiming {
                    wake_ms: t.wake_ms,
                    ecs_acquired_ms: t.ecs_acquired_ms,
                    capture_ms: t.capture_ms,
                },
            )?;
        }
        map.end()?;
        Ok(wire)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pool {
    width: usize,
    period: usize,
    count: usize,
    sum: Vec<f32>,
    max: Vec<f32>,
    last: Vec<f32>,
    quarter: [Vec<f32>; 4],
    counts: [usize; 4],
}
impl Pool {
    fn check(&self, tick: i64, period: i64) -> Result<()> {
        let count = (tick % period) as usize;
        let mut bins = [0; 4];
        for index in 0..count {
            bins[index * 4 / period as usize] += 1;
        }
        let valid = |v: &Vec<f32>, empty: bool| {
            v.len() == 512 && v.iter().all(|f| f.is_finite() && (!empty || *f == 0.))
        };
        ensure!(
            self.width == 512
                && self.period == period as usize
                && self.count == count
                && self.counts == bins
                && [&self.sum, &self.max, &self.last]
                    .iter()
                    .all(|v| valid(v, count == 0))
                && self.quarter.iter().zip(bins).all(|(q, n)| valid(q, n == 0)),
            "invalid partial pool"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Forward {
    h: [Vec<f32>; 3],
    pools: [Pool; 2],
}
#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    id: String,
    source: String,
    kind: String,
    target: String,
    resource_delta: Option<f32>,
    confidence: Option<f32>,
    time_ms: i64,
    origin: String,
    relevance: Option<f32>,
    urgent: bool,
}
#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Events {
    pending: Vec<Event>,
    seen: std::collections::BTreeMap<String, String>,
    last_ms: Option<i64>,
}

impl Events {
    // Only a new SetHealth can contribute an event. Account for the original
    // 32-event limit even when several packets have the same capture time.
    fn check(
        &mut self,
        sample: &Sample,
        stored: &Self,
        event_ids: &Value,
        event_bits: &[u32],
    ) -> Result<()> {
        for c in &sample.new_carriers {
            let id = format!("{}.set_health.{}", sample.session, c.0);
            let event = Event {
                id: id.clone(),
                source: id.clone(),
                kind: "body_observed".into(),
                target: "self_body".into(),
                time_ms: c.1,
                origin: "observed".into(),
                resource_delta: None,
                confidence: None,
                relevance: None,
                urgent: false,
            };
            ensure!(
                self.seen
                    .insert(id, sha(&serde_json::to_vec(&event)?))
                    .is_none(),
                "reused HUD event"
            );
            self.pending.push(event);
        }
        self.pending
            .sort_by(|a, b| (a.time_ms, &a.id).cmp(&(b.time_ms, &b.id)));
        let ids: Vec<_> = self
            .pending
            .drain(..self.pending.len().min(32))
            .map(|e| e.id)
            .collect();
        self.last_ms = Some(sample.capture_ms);
        ensure!(
            stored == self && *event_ids == json!(ids),
            "observed event identifiers, queue or digests disagree"
        );
        // Resident::advance starts with +0 and only writes this block when
        // project_events returns Some. A pending event can outlive its packet.
        ensure!(
            !ids.is_empty() || event_bits.iter().all(|bits| *bits == 0),
            "nonzero event input without an accepted event"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: String,
    tick: i64,
    group_updates: [i64; 3],
    logical_last_update_ms: [i64; 3],
    input_bits: Vec<u32>,
    slot_reads: Value,
    input_sha256: String,
    source_chain: String,
    previous: Option<Sample>,
    events: Events,
    forward: Forward,
}
fn clock(tick: i64) -> ([i64; 3], [i64; 3]) {
    (PERIOD.map(|p| tick / p), PERIOD.map(|p| tick / p * p * 100))
}
fn check_hidden(h: &[Vec<f32>; 3], tick: i64, prior: Option<&Step>) -> Result<()> {
    for (i, v) in h.iter().enumerate() {
        ensure!(
            v.len() == DIM[i] && v.iter().all(|f| f.is_finite()),
            "invalid hidden vector"
        );
        if tick == 0 || tick % PERIOD[i] != 0 {
            ensure!(
                v.iter()
                    .enumerate()
                    .all(|(j, x)| x.to_bits() == prior.map_or(0, |p| p.h[i][j].to_bits())),
                "changed held group {i}"
            );
        }
    }
    Ok(())
}
impl Snapshot {
    fn decode(state: &Value, tick: i64, prior: Option<&Step>) -> Result<Self> {
        let raw = state["snapshot"]
            .as_str()
            .context("missing stored snapshot")?;
        ensure!(
            state["snapshot_sha256"] == sha(raw.as_bytes()),
            "snapshot digest mismatch"
        );
        let s: Self = serde_json::from_str(raw)?;
        ensure!(
            s.version == "continuous.own-hud.snapshot.v1"
                && s.tick == tick
                && (s.group_updates, s.logical_last_update_ms) == clock(tick)
                && s.input_bits.len() == if tick == 0 { 0 } else { 512 }
                && s.input_bits.iter().all(|v| f32::from_bits(*v).is_finite())
                && s.input_sha256
                    == sha(&s
                        .input_bits
                        .iter()
                        .flat_map(|n| n.to_le_bytes())
                        .collect::<Vec<_>>())
                && serde_json::to_string(&s)? == raw,
            "invalid snapshot version, clock, input hash or noncanonical encoding"
        );
        check_hidden(&s.forward.h, tick, prior)?;
        for (pool, period) in s.forward.pools.iter().zip([10, 600]) {
            pool.check(tick, period)?;
        }
        Ok(s)
    }
    fn check_reads(&self, sample: &Sample) -> Result<()> {
        let age = sample.capture_ms - sample.carrier.1;
        let reads = &self.slot_reads;
        let bits = &self.input_bits;
        ensure!(
            reads["body"]
                == json!({"age_ms":age,"source_packet":sample.carrier.0,"sample_id":sample.sample_id})
                && reads["teacher_count"] == 0
                && reads["new_credit"] == 0
                && reads["qualifying_extended"] == true
                && reads["other_block_uses"] == json!([])
                && reads.as_object().is_some_and(|r| r.len() == 6)
                && bits[256] == (sample.carrier.3 as f32 / 20.).to_bits()
                && bits[257] == 1f32.to_bits()
                && bits[286] == (age as f32 / 3_600_000.).min(1.).to_bits()
                && bits[287] == 1f32.to_bits()
                && bits[258..286].iter().chain(&bits[288..]).all(|v| *v == 0),
            "invalid body source, mask or research-only usage"
        );
        Ok(())
    }
}

pub(super) struct Step {
    pub sample: Sample,
    pub applied: Value,
    pub input_bits: Vec<u32>,
    pub slot_reads: Value,
    pub state_sha: String,
    pub snapshot_sha: String,
    pub input_sha: String,
    pub source_sha: String,
    pub chain: String,
    pub received_unix_us: i64,
    pub read_ms: i64,
    pub started: i64,
    pub finished: i64,
    pub ack: Option<i64>,
    pub counts: [i64; 3],
    pub clocks: [i64; 3],
    pub h: [Vec<f32>; 3],
}
fn ms(v: &Value, field: &str) -> Result<i64> {
    v[field]
        .as_i64()
        .filter(|x| *x >= 0)
        .with_context(|| format!("invalid {field}"))
}

#[derive(Default)]
pub(super) struct History {
    pub identity: Value,
    pub birth: Value,
    pub end: Option<Value>,
    pub steps: Vec<Step>,
    events: Events,
    input_bytes: usize,
    state_bytes: usize,
}
impl History {
    fn scope(reg: &Registration) -> Result<()> {
        ensure!(
            reg.format == crate::VERSION
                && reg.agent == ACTOR
                && reg.branch.starts_with("continuous-hud-")
                && reg.branch.len() <= 90
                && reg.first == 1
                && (2..=LIMIT + 2).contains(&reg.last),
            "expected a v2 continuous HUD prefix from birth"
        );
        Ok(())
    }

    pub fn visit(&mut self, reg: &Registration, cols: &[Field]) -> Result<()> {
        Self::scope(reg)?;
        let [
            _,
            _,
            Field::Long(rev),
            Field::Long(1),
            Field::Str(commit),
            Field::Bytes(bytes),
            Field::Bytes(hash),
            Field::Str(refs),
            Field::Str(outbound),
            ..,
        ] = cols
        else {
            bail!("wrong writer epoch or frame shape")
        };
        let state: Value = serde_json::from_slice(bytes.data())?;
        ensure!(
            self.end.is_none()
                && state["scope"] == reg.branch
                && outbound == "[]"
                && serde_json::to_vec(&state)? == bytes.data(),
            "invalid scope, frame encoding or unexpected intent"
        );
        let state_sha = hex::encode(hash.data());
        let fields = state.as_object().context("expected HUD object")?.len();
        match state["format"].as_str() {
            Some("continuous.hud.birth.v1") => {
                ensure!(
                    fields == 7
                        && *rev == 1
                        && commit == "birth"
                        && refs == "[]"
                        && state["writer_epoch"] == 1
                        && sha(state["registration"]
                            .as_str()
                            .context("missing registration")?
                            .as_bytes())
                            == REG
                        && sha(&serde_json::to_vec(&state["identity"])?) == MODEL
                        && state["identity"]["profile"] == "REFERENCE_ONLY"
                        && state["identity"]["qualification"] == "NOT_QUALIFIED",
                    "wrong birth, registration or effective model"
                );
                let zero = Snapshot::decode(&state, 0, None)?;
                ensure!(
                    zero.previous.is_none()
                        && zero.source_chain == REG
                        && zero.slot_reads == json!([])
                        && zero.events.pending.is_empty()
                        && zero.events.seen.is_empty()
                        && zero.events.last_ms.is_none(),
                    "invalid origin"
                );
                self.identity = state["identity"].clone();
                self.birth = json!({"revision":rev,"commit_id":commit,"state_sha256":state_sha,"snapshot_sha256":state["snapshot_sha256"]});
            }
            Some("continuous.hud.step.v1") => {
                let tick = *rev - 1;
                ensure!(
                    fields == 12
                        && !self.birth.is_null()
                        && (1..=LIMIT).contains(&tick)
                        && state["tick"] == tick
                        && commit == &format!("step.{tick}"),
                    "wrong step or missing birth"
                );
                self.step(&reg.branch, tick, &state, refs, state_sha)?;
                self.state_bytes += bytes.len();
            }
            Some("continuous.hud.end.v1") => {
                ensure!(
                    fields == 10 && commit == "end" && *rev == reg.last && refs == "[]",
                    "invalid terminal revision"
                );
                self.terminate(&state)?;
                self.end = Some(
                    json!({"revision":rev,"commit_id":commit,"state_sha256":state_sha,"state":state}),
                );
            }
            _ => bail!("unexpected HUD frame version"),
        }
        Ok(())
    }

    fn step(
        &mut self,
        branch: &str,
        tick: i64,
        state: &Value,
        refs: &str,
        state_sha: String,
    ) -> Result<()> {
        let prior = self.steps.last_mut();
        let mut s = Snapshot::decode(state, tick, prior.as_deref())?;
        let sample = s.previous.take().context("missing observed sample")?;
        sample.check(branch, tick, prior.as_ref().map(|p| &p.sample))?;
        s.check_reads(&sample)?;
        self.events.check(
            &sample,
            &s.events,
            &s.slot_reads["event_ids"],
            &s.input_bits[..256],
        )?;
        let input = sample.input(refs, state)?;
        let before = prior.as_ref().map_or(REG, |p| p.chain.as_str());
        ensure!(
            s.source_chain == sha(&serde_json::to_vec(&(before, &input.sha256))?),
            "broken source chain"
        );
        let ack = ms(state, "previous_commit_ack_ms")?;
        let read_ms = ms(state, "read_ms")?;
        let started = ms(state, "model_started_ms")?;
        let finished = ms(state, "model_finished_ms")?;
        ensure!(
            state["capture_ms"] == sample.capture_ms
                && (0..=500).contains(&(read_ms - sample.capture_ms))
                && ack <= read_ms
                && read_ms <= started
                && started <= finished,
            "invalid observation or processing clock"
        );
        if let Some(p) = prior {
            ensure!(
                p.finished <= ack,
                "commit acknowledgment precedes calculation"
            );
            p.ack = Some(ack);
        } else {
            self.birth["commit_ack_ms"] = ack.into();
        }
        self.input_bytes += input.payload_length;
        self.steps.push(Step {
            applied: serde_json::to_value(&input)?,
            input_bits: s.input_bits,
            slot_reads: s.slot_reads,
            sample,
            state_sha,
            snapshot_sha: state["snapshot_sha256"]
                .as_str()
                .context("snapshot SHA")?
                .to_owned(),
            source_sha: input.sha256,
            input_sha: s.input_sha256,
            chain: s.source_chain,
            received_unix_us: input.received_unix_us,
            read_ms,
            started,
            finished,
            ack: None,
            counts: s.group_updates,
            clocks: s.logical_last_update_ms,
            h: s.forward.h,
        });
        Ok(())
    }

    fn terminate(&mut self, state: &Value) -> Result<()> {
        let (last, prior) = self.steps.split_last().context("no committed samples")?;
        let n = last.sample.tick;
        let stats = &state["stats"];
        let ack = ms(state, "last_commit_ack_ms")?;
        ensure!(
            ack >= last.finished,
            "terminal acknowledgment precedes calculation"
        );
        // submit itself was never saved. Every measured ack - submit must
        // lie in [0, ack - model_finished], including the terminal sample.
        let mut bound = ack - last.finished;
        for step in prior {
            let known = step.ack.context("missing preceding acknowledgment")?;
            bound = bound.max(known - step.finished);
        }
        ensure!(
            ms(stats, "maximum_db_ack_ms")? <= bound,
            "impossible maximum database acknowledgment delay"
        );
        let attempt = state.get("unapplied").context("missing unapplied field")?;
        if !attempt.is_null() {
            ensure!(
                n < LIMIT
                    && attempt.as_object().is_some_and(|m| m.len() == 3)
                    && attempt["tick"] == n + 1
                    && attempt["raw"].is_string()
                    && ms(attempt, "received_ms")? >= ack,
                "invalid unapplied input or receipt clock"
            );
        }
        let done = state["completed"]
            .as_bool()
            .context("missing terminal status")?;
        let samples = self.steps.iter().map(|s| &s.sample);
        ensure!(
            state["unqualified"] == true
                && state["model_action_count"] == 0
                && state["credit_count"] == 0
                && stats.as_object().is_some_and(|m| m.len() == 15)
                && stats["samples"] == n
                && stats["origin_ms"] == last.sample.origin_ms
                && stats["last_capture_ms"] == last.sample.capture_ms
                && stats["last_watermark"] == last.sample.watermark
                && stats["new_hud_carriers"]
                    == samples.clone().map(|s| s.new_carriers.len()).sum::<usize>()
                && stats["held_only_samples"]
                    == samples
                        .clone()
                        .filter(|s| s.new_carriers.is_empty())
                        .count()
                && stats["equal_watermarks"]
                    == self
                        .steps
                        .windows(2)
                        .filter(|w| w[0].sample.watermark == w[1].sample.watermark)
                        .count()
                && stats["input_bytes"] == self.input_bytes
                && stats["state_bytes"] == self.state_bytes
                && stats["maximum_capture_lateness_ms"]
                    == samples
                        .clone()
                        .map(|s| s.capture_ms - s.origin_ms - 100 * s.tick)
                        .max()
                        .unwrap_or_default()
                && stats["maximum_queue_ms"]
                    == self
                        .steps
                        .iter()
                        .map(|s| s.read_ms - s.sample.capture_ms)
                        .max()
                        .unwrap_or_default()
                && stats["maximum_forward_ms"]
                    == self
                        .steps
                        .iter()
                        .map(|s| s.finished - s.started)
                        .max()
                        .unwrap_or_default()
                && stats["minimum_food"]
                    == samples
                        .clone()
                        .map(|s| s.carrier.3)
                        .min()
                        .unwrap_or_default()
                && stats["maximum_food"] == samples.map(|s| s.carrier.3).max().unwrap_or_default()
                && if done {
                    n == LIMIT && state.get("error") == Some(&Value::Null) && attempt.is_null()
                } else {
                    state["error"].as_str().is_some_and(|e| !e.is_empty())
                },
            "terminal status, usage, clock or sample statistics disagree"
        );
        self.steps.last_mut().context("no committed sample")?.ack = Some(ack);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRANCH: &str = "continuous-hud-test";

    #[test]
    fn another_applied_reference_is_rejected_even_with_valid_sample_digest() {
        let s = sample();
        let wire = s.wire().unwrap();
        let hash = sha(&wire);
        let state = json!({"source_id":s.sample_id,"source_sha256":hash});
        let input = json!({
            "position":0,"record_id":s.sample_id,"world_id":s.scope,"world_epoch":s.epoch,
            "world_boot_id":sha(s.world_incarnation.as_bytes()),"source_id":"ordinary.hud.samples",
            "source_boot_id":s.session,"source_seq":1,"ingest_seq":1,"received_unix_us":1,
            "payload_length":wire.len(),"sha256":hash
        });
        s.input(&json!([input]).to_string(), &state).unwrap();
        for (key, wrong) in [
            ("record_id", json!("hud.2")),
            ("source_boot_id", json!("azalea.another")),
            ("world_id", json!("continuous-hud-other")),
            ("ingest_seq", json!(2)),
            ("world_boot_id", json!(sha(b"other"))),
            ("sha256", json!(sha(b"other"))),
        ] {
            let mut mixed = input.clone();
            mixed[key] = wrong;
            assert!(
                s.input(&json!([mixed]).to_string(), &state).is_err(),
                "{key}"
            );
        }
    }

    fn sample() -> Sample {
        serde_json::from_value(json!({
            "format":"ordinary.hud.cycle.v1","actor":"HudResident","epoch":1,"scope":BRANCH,
            "tick":1,"sample_id":"hud.1","world_incarnation":"local","session":"azalea.test",
            "host_boot":"0".repeat(36),"uuid":"1".repeat(36),"entity":4,"login_packet":1,
            "generation":1,"living":true,"survival":true,"own_hp":[2,20.0],"watermark":3,
            "origin_ms":1000,"capture_ms":1100,"carrier":[2,1080,20.0,19,1.0],
            "new_carriers":[[2,1080,20.0,19,1.0]]
        }))
        .unwrap()
    }

    #[test]
    fn holding_a_carrier_is_legal_but_duplicate_evidence_or_a_gap_is_not() {
        let first = sample();
        first.check(BRANCH, 1, None).unwrap();
        let mut second = sample();
        second.tick = 2;
        second.sample_id = "hud.2".into();
        second.capture_ms = 1299;
        let check = |s: &Sample| s.check(BRANCH, 2, Some(&first));
        assert!(check(&second).is_err());
        second.new_carriers.clear();
        check(&second).unwrap();
        second.capture_ms = 1300;
        assert!(check(&second).is_err());
        second.capture_ms = 1200;
        second.session = "azalea.other".into();
        assert!(check(&second).is_err());
        second.session.clone_from(&first.session);
        second.carrier.3 = 18;
        assert!(check(&second).is_err());
    }

    #[test]
    fn input_requires_one_exact_reference_and_matching_observation_bytes() {
        let mut s = sample();
        let wire = s.wire().unwrap();
        let hash = sha(&wire);
        let state = json!({"source_id":"hud.1","source_sha256":hash});
        let mut entry = json!({
            "position":0,"record_id":"hud.1","world_id":BRANCH,"world_epoch":1,
            "world_boot_id":sha(b"local"),"source_id":"ordinary.hud.samples",
            "source_boot_id":"azalea.test","source_seq":1,"ingest_seq":1,"received_unix_us":1,
            "payload_length":wire.len(),"sha256":hash
        });
        let refs = json!([entry]).to_string();
        s.input(&refs, &state).unwrap();
        assert!(s.input("[]", &state).is_err());
        assert!(s.input(&json!([entry, entry]).to_string(), &state).is_err());
        entry["source_seq"] = 2.into();
        assert!(s.input(&json!([entry]).to_string(), &state).is_err());
        s.capture_ms += 1;
        assert!(s.input(&refs, &state).is_err());
    }

    #[test]
    fn each_clock_and_held_vector_is_checked_at_binary32_precision() {
        assert_eq!(clock(599), ([599, 59, 0], [59900, 59000, 0]));
        assert_eq!(clock(600), ([600, 60, 1], [60000, 60000, 60000]));
        assert_eq!(clock(619), ([619, 61, 1], [61900, 61000, 60000]));
        let mut h = DIM.map(|n| vec![0.0; n]);
        check_hidden(&h, 0, None).unwrap();
        h[2][511] = -0.0;
        assert!(check_hidden(&h, 1, None).is_err());
        check_hidden(&h, 600, None).unwrap();
        h[0][0] = f32::INFINITY;
        assert!(check_hidden(&h, 600, None).is_err());
        h[0].clear();
        assert!(check_hidden(&h, 600, None).is_err());
    }

    #[test]
    fn empty_event_queue_requires_positive_zero_in_every_event_input() {
        let mut s = sample();
        s.tick = 2;
        s.sample_id = "hud.2".into();
        s.capture_ms = 1200;
        s.new_carriers.clear();
        let stored = Events {
            last_ms: Some(s.capture_ms),
            ..Default::default()
        };
        let mut bits = [0u32; 256];
        let check = |input: &[u32]| Events::default().check(&s, &stored, &json!([]), input);
        check(&bits).unwrap();
        bits[0] = 1;
        assert!(check(&bits).is_err());
        bits[0] = 0;
        bits[255] = (-0f32).to_bits();
        assert!(check(&bits).is_err());

        // A previously queued event can be accepted on a held sample.
        let mut queue = Events::default();
        queue.pending.push(Event {
            id: "queued".into(),
            source: "queued".into(),
            kind: "body_observed".into(),
            target: "self_body".into(),
            resource_delta: None,
            confidence: None,
            time_ms: 1080,
            origin: "observed".into(),
            relevance: None,
            urgent: false,
        });
        bits[0] = 0.5f32.to_bits();
        queue.check(&s, &stored, &json!(["queued"]), &bits).unwrap();
    }

    // Only the fields read by the terminal validator are populated.
    fn terminal(n: i64) -> (History, Value) {
        let mut history = History::default();
        for tick in 1..=n {
            let mut s = sample();
            s.tick = tick;
            s.capture_ms = s.origin_ms + 100 * tick;
            if tick > 1 {
                s.new_carriers.clear();
            }
            let read_ms = s.capture_ms + 2;
            let finished = read_ms + 3;
            history.steps.push(Step {
                applied: Value::Null,
                input_bits: Vec::new(),
                slot_reads: Value::Null,
                sample: s,
                read_ms,
                started: read_ms,
                finished,
                ack: (tick < n).then_some(finished + 58),
                received_unix_us: 1,
                state_sha: String::new(),
                snapshot_sha: String::new(),
                input_sha: String::new(),
                source_sha: String::new(),
                chain: String::new(),
                counts: clock(tick).0,
                clocks: clock(tick).1,
                h: Default::default(),
            });
        }
        let end = json!({
            "unqualified":true,"model_action_count":0,"credit_count":0,
            "completed":n==LIMIT,"unapplied":null,"error":(n<LIMIT).then_some("interrupted"),
            "last_commit_ack_ms":1000+100*n+5+10,
            "stats":{"samples":n,"origin_ms":1000,"last_capture_ms":1000+100*n,
                "last_watermark":3,"new_hud_carriers":1,"held_only_samples":n-1,"equal_watermarks":n-1,
                "input_bytes":0,"state_bytes":0,"maximum_capture_lateness_ms":0,"maximum_queue_ms":2,
                "maximum_forward_ms":3,"maximum_db_ack_ms":57,"minimum_food":19,"maximum_food":19}
        });
        (history, end)
    }

    #[test]
    fn terminal_delay_must_fit_the_largest_known_acknowledgment_window() {
        for n in [2, LIMIT] {
            let (mut history, mut end) = terminal(n);
            let field = "maximum_db_ack_ms";
            for bad in [
                json!(99),
                json!(59),
                json!(-1),
                json!(1.5),
                json!("57"),
                Value::Null,
            ] {
                end["stats"][field] = bad;
                assert!(history.terminate(&end).is_err());
            }
            end["stats"].as_object_mut().unwrap().remove(field);
            assert!(history.terminate(&end).is_err());
            assert!(history.steps.last().unwrap().ack.is_none());
            for valid in [0, 57, 58] {
                end["stats"][field] = valid.into();
                history.terminate(&end).unwrap();
            }
        }
        let (mut history, mut end) = terminal(1);
        assert!(history.terminate(&end).is_err());
        end["stats"]["maximum_db_ack_ms"] = 10.into();
        history.terminate(&end).unwrap();
        assert_eq!(history.steps[0].ack, Some(1115));
    }

    #[test]
    fn terminal_attempt_must_be_explicit_and_follow_the_last_acknowledgment() {
        let (mut history, mut end) = terminal(2);
        end.as_object_mut().unwrap().remove("unapplied");
        assert!(history.terminate(&end).is_err());
        for invalid in [
            json!({"tick":3}),
            json!({"tick":3,"received_ms":1214,"raw":"bad"}),
            json!({"tick":4,"received_ms":1215,"raw":"bad"}),
        ] {
            end["unapplied"] = invalid;
            assert!(history.terminate(&end).is_err());
        }
        end["unapplied"] = json!({"tick":3,"received_ms":1215,"raw":"bad"});
        history.terminate(&end).unwrap();
        let (mut history, mut end) = terminal(LIMIT);
        end["unapplied"] = json!({"tick":LIMIT+1,"received_ms":64000,"raw":"bad"});
        assert!(history.terminate(&end).is_err());
    }

    #[test]
    fn legacy_archives_subranges_and_other_worlds_are_ineligible() {
        let mut reg = Registration::new(ACTOR.into(), BRANCH.into(), 1, 2, 1).unwrap();
        History::scope(&reg).unwrap();
        reg.format = crate::LEGACY.into();
        assert!(History::scope(&reg).is_err());
        reg.format = crate::VERSION.into();
        reg.first = 2;
        assert!(History::scope(&reg).is_err());
        reg.first = 1;
        reg.branch = "decision-test".into();
        assert!(History::scope(&reg).is_err());
    }
}
