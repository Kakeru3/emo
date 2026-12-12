//! A physical-clock adapter for the frozen three-rate candidate.
use super::observed_hud;
use super::*;
use cycle_encoder::{Content, Event, EventQueue, Origin, Target};
use serde_json::Value;

pub const REGISTRATION: &str = include_str!("../../profiles/continuous-hud-v1.md");
pub const REG: &str = "537ee501646e5c423d9ff65281b12e250bcdbd76baa7d0b03ce60eedf0015790";
pub const TICKS: u64 = 620;
pub type Carrier = (u64, u64, f32, u32, f32);
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Value>,
    pub tick: u64,
    pub sample_id: String,
    pub scope: String,
    pub epoch: i64,
    pub world_incarnation: String,
    pub host_boot: String,
    pub actor: String,
    pub uuid: String,
    pub session: String,
    pub entity: i32,
    pub login_packet: u64,
    pub generation: u64,
    pub living: bool,
    pub survival: bool,
    pub own_hp: (u64, f32),
    pub origin_ms: u64,
    pub capture_ms: u64,
    pub watermark: u64,
    pub carrier: Carrier,
    pub new_carriers: Vec<Carrier>,
}
impl Sample {
    pub fn validate(&self, scope: &str, epoch: i64, previous: Option<&Self>) -> Result<()> {
        self.validate_extent(scope, epoch, previous, TICKS)
    }
    fn validate_extent(
        &self,
        scope: &str,
        epoch: i64,
        previous: Option<&Self>,
        extent: u64,
    ) -> Result<()> {
        let tick = previous.map_or(1, |p| p.tick.saturating_add(1));
        if !(1..=extent).contains(&tick) {
            return Err("source has exceeded registered extent".into());
        }
        let due = self
            .origin_ms
            .checked_add(100 * tick)
            .ok_or("clock overflow")?;
        if let Some(t) = &self.timing {
            let wake = t["wake_ms"].as_u64().ok_or("missing timer wake")?;
            let lock = t["ecs_acquired_ms"]
                .as_u64()
                .ok_or("missing ECS acquisition")?;
            if !(due..=self.capture_ms).contains(&wake)
                || !(wake..=self.capture_ms).contains(&lock)
                || t["capture_ms"] != self.capture_ms
            {
                return Err("inconsistent measured sampling interval".into());
            }
        }
        let carrier_ok = |c: &Carrier| {
            c.0 >= self.login_packet
                && c.0 <= self.watermark
                && c.1 <= self.capture_ms
                && c.2.is_finite()
                && c.2 > 0.
                && c.3 <= 20
                && c.4.is_finite()
                && (0.0..=20.).contains(&c.4)
        };
        if self.format != "ordinary.hud.cycle.v1"
            || self.scope != scope
            || self.epoch != epoch
            || self.tick != tick
            || !(1..=extent).contains(&tick)
            || self.sample_id != format!("hud.{tick}")
            || self.actor != "HudResident"
            || self.uuid.len() != 36
            || self.host_boot.len() != 36
            || self.world_incarnation.is_empty()
            || !self.session.starts_with("azalea.")
            || !self.living
            || !self.survival
            || self.generation != 1
            || self.login_packet == 0
            || self.own_hp.0 < self.login_packet
            || self.own_hp.0 > self.watermark
            || !self.own_hp.1.is_finite()
            || self.own_hp.1 <= 0.
            || !self.capture_ms.checked_sub(due).is_some_and(|ms| ms < 100)
            || !carrier_ok(&self.carrier)
            || self.new_carriers.len() > 256
            || !self.new_carriers.iter().all(carrier_ok)
            || self
                .new_carriers
                .windows(2)
                .any(|pair| pair[0].0 >= pair[1].0 || pair[0].1 > pair[1].1)
        {
            return Err("invalid clock cell, scoped body or personal carrier".into());
        }
        if let Some(p) = previous {
            if p.scope != self.scope
                || p.session != self.session
                || p.entity != self.entity
                || p.uuid != self.uuid
                || p.host_boot != self.host_boot
                || p.world_incarnation != self.world_incarnation
                || p.origin_ms != self.origin_ms
                || p.login_packet != self.login_packet
                || self.watermark < p.watermark
                || self.capture_ms <= p.capture_ms
                || self
                    .new_carriers
                    .iter()
                    .any(|c| c.0 <= p.watermark || c.1 < p.capture_ms)
                || self.new_carriers.last().unwrap_or(&p.carrier) != &self.carrier
            {
                return Err("discontinuous body, clock, watermark or carrier history".into());
            }
        } else if self.new_carriers.as_slice() != [self.carrier] {
            return Err("initial HUD requires exactly one actual absolute origin".into());
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub version: String,
    pub tick: u64,
    pub group_updates: [u64; 3],
    pub logical_last_update_ms: [u64; 3],
    pub input_bits: Vec<u32>,
    pub slot_reads: Value,
    pub input_sha256: String,
    pub source_chain: String,
    pub previous: Option<Sample>,
    pub events: EventQueue,
    pub forward: SavedForward,
}
pub struct Resident {
    extent: u64,
    model: Model,
    device: Device,
    forward: Forward,
    events: EventQueue,
    previous: Option<Sample>,
    chain: String,
    pub identity: Value,
}
pub fn group_clock(tick: u64) -> ([u64; 3], [u64; 3]) {
    let count = RATES.map(|period| tick / period as u64);
    (
        count,
        std::array::from_fn(|i| count[i] * RATES[i] as u64 * 100),
    )
}
fn bits_hash(bits: &[u32]) -> String {
    cycle_encoder::sha(
        &bits
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    )
}
impl Resident {
    pub fn load(path: &Path) -> Result<Self> {
        if cycle_encoder::sha(REGISTRATION.as_bytes()) != REG
            || file_hash(&path.join("manifest.json"))? != observed_hud::MANIFEST
        {
            return Err("different registered model".into());
        }
        let verified = Manifest::verified(path)?;
        let device = Device::flex();
        let model = verified.model(path, &device)?.valid();
        let identity = json!({"format":"continuous.own-hud.v1","qualification":"NOT_QUALIFIED","profile":"REFERENCE_ONLY","manifest":observed_hud::MANIFEST,
            "model_file":verified.files[0],"weights":verified.weights_sha256,"architecture":ARCH,"projection":PROJECTION,"input_schema":cycle_encoder::sha(cycle_encoder::PROFILE),
            "registration":REG,"group_dims":Profile::Full.dims(),"periods":RATES,"tau_seconds":TAU_SECONDS});
        Ok(Self {
            model,
            extent: TICKS,
            forward: Forward::new(Profile::Full, &device),
            device,
            events: EventQueue::default(),
            previous: None,
            chain: REG.into(),
            identity,
        })
    }
    pub fn decision_run(path: &Path) -> Result<Self> {
        let mut state = Self::load(path)?;
        state.extent = 930;
        Ok(state)
    }
    /// Branch evaluation consumes only an already advanced personal state.
    pub fn branches(&self, actions: &[Action]) -> Result<Value> {
        let sample = self.previous.as_ref().ok_or("missing observed origin")?;
        let current = Some((sample.carrier.3 * 50) as u16);
        let h = self.forward.joint();
        let mut rows = Vec::new();
        for &action in actions {
            if !matches!(action, Action::Eat | Action::Rest) {
                return Err("unmapped physical hypothesis".into());
            }
            let t = self.model.transition(h.clone(), action, &self.device);
            let latent = values(t.clone());
            let z = self.model.predictions(h.clone(), t);
            let logits = values(z.clone());
            let output = values(readout_with_current(z, [current, None, None], &self.device));
            if latent.len() != 2048
                || logits.len() != 30
                || output.len() != 30
                || !latent
                    .iter()
                    .chain(&logits)
                    .chain(&output)
                    .all(|x| x.is_finite())
            {
                return Err("invalid physical branch output".into());
            }
            let bits = |x: &Vec<f32>| x.iter().map(|n| n.to_bits()).collect::<Vec<_>>();
            rows.push(json!({"action":action,"transition":bits_hash(&bits(&latent)),"logits":bits(&logits),"readout":bits(&output)}));
        }
        Ok(
            json!({"tick":sample.tick,"sample":sample.sample_id,"weights":self.identity["weights"],"manifest":self.identity["manifest"],
            "source_chain":self.chain,"horizon_ticks":emo_training_data::HORIZONS,"anchor_mask":[true,false,false],"nutrition_persistence":sample.carrier.3 as f32/20.,
            "columns":["nutrition_fraction","fatigue_fraction","project_fraction","task_success_logit","promise_kept_logit","partner_response_logit"],"rows":rows}),
        )
    }
    pub fn zero(&self) -> Result<String> {
        self.encode_snapshot(vec![], json!([]))
    }
    fn encode_snapshot(&self, bits: Vec<u32>, reads: Value) -> Result<String> {
        let tick = self.previous.as_ref().map_or(0, |s| s.tick);
        let (updates, clocks) = group_clock(tick);
        serde_json::to_string(&Snapshot {
            version: "continuous.own-hud.snapshot.v1".into(),
            tick,
            group_updates: updates,
            logical_last_update_ms: clocks,
            input_sha256: bits_hash(&bits),
            input_bits: bits,
            slot_reads: reads,
            source_chain: self.chain.clone(),
            previous: self.previous.clone(),
            events: self.events.clone(),
            forward: self.forward.save(),
        })
        .map_err(err)
    }
    pub fn restore(&mut self, raw: &str, tick: u64) -> Result<()> {
        if tick > self.extent {
            return Err("checkpoint beyond registered extent".into());
        }
        let s: Snapshot = serde_json::from_str(raw).map_err(err)?;
        let (updates, clock) = group_clock(tick);
        if s.version != "continuous.own-hud.snapshot.v1"
            || s.tick != tick
            || s.group_updates != updates
            || s.logical_last_update_ms != clock
            || s.previous.as_ref().map_or(0, |v| v.tick) != tick
            || s.input_bits.len() != if tick == 0 { 0 } else { 512 }
            || bits_hash(&s.input_bits) != s.input_sha256
            || s.source_chain.len() != 64
        {
            return Err("invalid saved simulation clock/input closure".into());
        }
        self.forward = Forward::restore(s.forward, Profile::Full, tick, &self.device)?;
        self.previous = s.previous;
        self.events = s.events;
        self.chain = s.source_chain;
        if self.encode_snapshot(s.input_bits, s.slot_reads)? != raw {
            return Err("numerical snapshot did not round-trip exactly".into());
        }
        Ok(())
    }
    pub fn advance(
        &mut self,
        sample: Sample,
        scope: &str,
        epoch: i64,
        raw: &[u8],
    ) -> Result<String> {
        sample.validate_extent(scope, epoch, self.previous.as_ref(), self.extent)?;
        let incoming = sample
            .new_carriers
            .iter()
            .map(|c| {
                let id = format!("{}.set_health.{}", sample.session, c.0);
                Event {
                    id: id.clone(),
                    source: id,
                    kind: "body_observed".into(),
                    target: Some(Target::SelfBody),
                    resource_delta: None,
                    confidence: None,
                    time_ms: c.1,
                    origin: Origin::Observed,
                    relevance: None,
                    urgent: false,
                }
            })
            .collect();
        let accepted = self.events.advance(incoming, sample.capture_ms)?;
        let mut x = vec![0.; 512];
        if let Some(events) = Encoder::project_events(
            &self.model.encoder,
            &accepted,
            sample.capture_ms,
            Mode::MaskCurrentReceipt,
            &self.device,
        )? {
            x[..256].copy_from_slice(&values(events));
        }
        let mut body = [None; 16];
        body[0] = Some(sample.carrier.3 as f32 / 20.);
        body[15] = Some((sample.capture_ms - sample.carrier.1) as f32);
        x[256..288].copy_from_slice(&Content::Body(body).local(sample.capture_ms)?);
        let reads = json!({"body":{"sample_id":sample.sample_id,"source_packet":sample.carrier.0,"age_ms":sample.capture_ms-sample.carrier.1},
            "event_ids":accepted.iter().map(|e|&e.id).collect::<Vec<_>>(),"other_block_uses":[],"qualifying_extended":true,"teacher_count":0,"new_credit":0});
        self.forward.step_encoded(
            &RecurrentPass::inference(&self.model, &self.device),
            tensor(&x, &self.device),
        );
        self.chain = cycle_encoder::digest(&(&self.chain, cycle_encoder::sha(raw)));
        self.previous = Some(sample);
        self.encode_snapshot(x.iter().map(|v| v.to_bits()).collect(), reads)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn first() -> Sample {
        Sample {
            format: "ordinary.hud.cycle.v1".into(),
            tick: 1,
            timing: None,
            sample_id: "hud.1".into(),
            scope: "continuous-hud-test".into(),
            epoch: 1,
            world_incarnation: "private-1".into(),
            host_boot: "12345678-1234-1234-1234-123456789abc".into(),
            actor: "HudResident".into(),
            uuid: "ff345678-1234-1234-1234-123456789abc".into(),
            session: "azalea.source".into(),
            entity: 2,
            login_packet: 1,
            generation: 1,
            living: true,
            survival: true,
            own_hp: (4, 20.),
            origin_ms: 1000,
            capture_ms: 1101,
            watermark: 8,
            carrier: (4, 1050, 20., 20, 2.),
            new_carriers: vec![(4, 1050, 20., 20, 2.)],
        }
    }
    #[test]
    fn real_new_samples_can_hold_one_carrier_but_cannot_duplicate_its_event_or_advance_a_gap() {
        let s = first();
        s.validate(&s.scope, 1, None).unwrap();
        let mut held = s.clone();
        held.tick = 2;
        held.sample_id = "hud.2".into();
        held.capture_ms = 1200;
        held.new_carriers.clear();
        held.validate(&s.scope, 1, Some(&s)).unwrap();
        let mut duplicate = held.clone();
        duplicate.new_carriers.push(s.carrier);
        assert!(duplicate.validate(&s.scope, 1, Some(&s)).is_err());
        let mut gap = held.clone();
        gap.capture_ms = 1300;
        assert!(gap.validate(&s.scope, 1, Some(&s)).is_err());
        let mut bad = held.clone();
        bad.session = "azalea.returned".into();
        assert!(bad.validate(&s.scope, 1, Some(&s)).is_err());
        let mut packet = held.clone();
        packet.carrier = (9, 1199, 20., 19, 2.);
        packet.watermark = 9;
        packet.new_carriers = vec![packet.carrier];
        packet.validate(&s.scope, 1, Some(&s)).unwrap();
        packet.new_carriers.clear();
        assert!(packet.validate(&s.scope, 1, Some(&s)).is_err());
        assert_eq!(group_clock(599).0, [599, 59, 0]);
        assert_eq!(group_clock(600).0, [600, 60, 1]);
    }
}

#[cfg(test)]
mod decision_extent {
    use super::*;
    #[test]
    fn legacy_and_decision_bounds_stay_separate() {
        // An observed continuation past the former end belongs only to the extended study.
        let p:Sample=serde_json::from_value(json!({"format":"ordinary.hud.cycle.v1","tick":620,"sample_id":"hud.620","scope":"decision-42-full","epoch":1,"world_incarnation":"local","host_boot":"00000000-0000-0000-0000-000000000042","actor":"HudResident","uuid":"00000000-0000-0000-0000-000000000001","session":"azalea.1","entity":2,"login_packet":1,"generation":1,"living":true,"survival":true,"own_hp":[3,20.0],"origin_ms":1000,"capture_ms":63000,"watermark":5,"carrier":[3,1000,20.0,20,2.0],"new_carriers":[]})).unwrap();
        let mut current = p.clone();
        current.tick = 621;
        current.sample_id = "hud.621".into();
        current.capture_ms = 63100;
        assert!(current.validate(&p.scope, 1, Some(&p)).is_err());
        current.validate_extent(&p.scope, 1, Some(&p), 930).unwrap();
        current.capture_ms += 100;
        assert!(current.validate_extent(&p.scope, 1, Some(&p), 930).is_err());
        current.capture_ms -= 100;
        current.session = "azalea.reconnect".into();
        assert!(current.validate_extent(&p.scope, 1, Some(&p), 930).is_err());
    }
}
