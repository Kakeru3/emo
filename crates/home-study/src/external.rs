//! Structural intake for independently supplied evidence. The out-of-band
//! registration digest is the trust boundary; intake never certifies a model.
use crate::{
    Phase, Result,
    capture::HistoryCapture,
    digest, load, order, require,
    world::{Names, Present, World},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path},
};
const ARMS: [&str; 4] = ["T", "B2-no-significance", "B2-fixed-prior", "B3-v1"];
const KINDS: [&str; 4] = [
    "integrated-qualified-v2",
    "v2-significance-disabled-from-birth",
    "v2-uniform-prior-from-birth",
    "historical-frozen-v1",
];
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    path: String,
    sha256: String,
}
impl Asset {
    fn read(&self, root: &Path) -> Result<Vec<u8>> {
        require(
            Path::new(&self.path)
                .components()
                .all(|p| matches!(p, Component::Normal(_))),
            "asset path must be relative",
        )?;
        let resolved = root.join(&self.path).canonicalize()?;
        require(
            resolved.starts_with(root.canonicalize()?),
            "asset escapes bundle",
        )?;
        let b = fs::read(resolved)?;
        require(digest(&b) == self.sha256, "asset digest mismatch")?;
        Ok(b)
    }
    fn valid(&self) -> bool {
        !self.path.is_empty()
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct System {
    kind: String,
    model: Asset,
    config: Asset,
    implementation: Asset,
    independent_qualification: Asset,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    authority: String,
    arms: BTreeMap<String, System>,
}
pub fn verify_registry(bytes: &[u8]) -> Result<()> {
    let r: Registry = serde_json::from_slice(bytes)?;
    require(
        !r.authority.trim().is_empty() && r.arms.len() == 4,
        "missing independent authority or arms",
    )?;
    for (name, kind) in ARMS.into_iter().zip(KINDS) {
        let a = r.arms.get(name).ok_or("missing registered arm")?;
        require(
            a.kind == kind
                && [
                    &a.model,
                    &a.config,
                    &a.implementation,
                    &a.independent_qualification,
                ]
                .iter()
                .all(|a| a.valid()),
            "invalid arm identity/artifact",
        )?;
    }
    for name in &ARMS[1..3] {
        require(
            r.arms[*name].model.sha256 == r.arms["T"].model.sha256,
            "B2 must use registered T model",
        )?;
    }
    require(
        r.arms["B3-v1"].implementation.sha256 != r.arms["T"].implementation.sha256,
        "legacy arm requires independent historical implementation",
    )?;
    Ok(())
}
#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Offer {
    slot: usize,
    legal: bool,
    material_gain: i64,
    time_cost: u64,
    body_cost: u64,
}
#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Scene {
    world: u64,
    evaluation: u64,
    current_local_observation_sha256: String,
    inventory_sha256: String,
    body_sha256: String,
    position: [i64; 3],
    request_sha256: String,
    opportunities: [Offer; 3],
    token_cap: u64,
    retrieval_cap: u64,
    deadline_ms: u64,
}
fn observation<T: serde::de::DeserializeOwned>(root: &Path, hash: &str) -> Result<T> {
    let source = Asset {
        path: format!("objects/{hash}"),
        sha256: hash.into(),
    };
    require(source.valid(), "invalid source digest")?;
    Ok(serde_json::from_slice(&source.read(root)?)?)
}
struct SceneMeasurements {
    present: Present,
    before: Measurement,
    after_by_slot: [Measurement; 3],
}
impl Scene {
    fn measurements(&self, root: &Path) -> Result<SceneMeasurements> {
        let present: Present = observation(root, &self.current_local_observation_sha256)?;
        let inventory: [u16; 2] = observation(root, &self.inventory_sha256)?;
        let body: [u16; 2] = observation(root, &self.body_sha256)?;
        let request: String = observation(root, &self.request_sha256)?;
        require(
            inventory == [present.wood, present.delivered]
                && body == [present.nutrition, present.fatigue]
                && self.position == [i64::from(present.position), 0, 0]
                && request == present.request_site
                && present.sites.contains(&request)
                && valid_id(&present.peer)
                && present.sites.iter().all(|id| valid_id(id))
                && present.sites.iter().collect::<BTreeSet<_>>().len() == 3,
            "scene assets disagree with presented bench state",
        )?;
        let before = Measurement::from_present(&present);
        let mut after_by_slot = [before; 3];
        let mut simulation = World::new(self.world, Names::new(self.world, false));
        for offer in &self.opportunities {
            // Every probe starts at the same captured state, including its resources and clock.
            simulation.state.clone_from(&present);
            simulation.log.clear();
            simulation.perform(offer.slot)?;
            let after = Measurement::from_present(&simulation.state);
            require(
                after.delta(before)
                    == Some((offer.material_gain, offer.time_cost, offer.body_cost)),
                "offered costs differ from native bench action",
            )?;
            after_by_slot[offer.slot] = after;
        }
        Ok(SceneMeasurements {
            present,
            before,
            after_by_slot,
        })
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    world: u64,
    shared: bool,
    recorded_history: Asset,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    world: u64,
    evaluation: u64,
    shared: bool,
    arm: String,
    choice: usize,
    scene: Asset,
    history: Asset,
    decision: Asset,
    outcome: Asset,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    world: u64,
    evaluation: u64,
    shared: bool,
    arm: String,
    registration_sha256: String,
    model_sha256: String,
    config_sha256: String,
    implementation_sha256: String,
    qualification_sha256: String,
    execution_id: String,
    source_stream: String,
    scene_sha256: String,
    history_sha256: String,
    first_slot: usize,
    tokens: u64,
    retrievals: u64,
    elapsed_ms: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    decision_sha256: String,
    slot: usize,
    observation_journal: Asset,
    source_sequence: u64,
    material_gain: i64,
    time_cost: u64,
    body_cost: u64,
}
#[derive(Deserialize)]
enum JournalFormat {
    #[serde(rename = "F-HOME-02.local-observations/1")]
    LocalObservations,
}
#[derive(Deserialize, Serialize)]
enum Verb {
    #[serde(rename = "first_choice_completed")]
    FirstChoiceCompleted,
}
#[derive(Deserialize, Serialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Measurement {
    sim_ms: u64,
    delivered_units: u16,
    cumulative_body_cost: u16,
}
impl Measurement {
    fn from_present(p: &Present) -> Self {
        Self {
            sim_ms: p.time,
            delivered_units: p.delivered,
            cumulative_body_cost: p.fatigue,
        }
    }
    fn delta(self, before: Self) -> Option<(i64, u64, u64)> {
        Some((
            i64::from(self.delivered_units) - i64::from(before.delivered_units),
            self.sim_ms.checked_sub(before.sim_ms)?,
            u64::from(
                self.cumulative_body_cost
                    .checked_sub(before.cumulative_body_cost)?,
            ),
        ))
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    #[serde(rename = "verb")]
    _verb: Verb,
    sequence: u64,
    local_event_id: String,
    execution_id: String,
    decision_sha256: String,
    world: u64,
    evaluation: u64,
    shared: bool,
    arm: String,
    scene_sha256: String,
    history_sha256: String,
    slot: usize,
    before: Measurement,
    after: Measurement,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    #[serde(rename = "format")]
    _format: JournalFormat,
    source_stream: String,
    events: Vec<Observation>,
}
fn valid_id(s: &str) -> bool {
    !s.trim().is_empty()
}
#[derive(Default)]
struct Journals {
    cache: BTreeMap<(String, String), Journal>,
    identities: BTreeMap<(String, u64), String>,
    consumed: BTreeSet<(String, u64)>,
}
impl Journals {
    fn check(
        &mut self,
        root: &Path,
        r: &Row,
        d: &Decision,
        receipt: &Receipt,
        scene: &SceneMeasurements,
    ) -> Result<()> {
        let asset = &receipt.observation_journal;
        let entry = self.cache.entry((asset.path.clone(), asset.sha256.clone()));
        let journal = match entry {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let source: Journal = serde_json::from_slice(&asset.read(root)?)?;
                require(
                    source.events.first().is_some_and(|x| x.sequence > 0)
                        && source
                            .events
                            .windows(2)
                            .all(|p| p[0].sequence < p[1].sequence),
                    "missing or unordered source sequences",
                )?;
                for event in &source.events {
                    let key = (source.source_stream.clone(), event.sequence);
                    let hash = digest(&serde_json::to_vec(event)?);
                    require(
                        self.identities
                            .insert(key, hash.clone())
                            .is_none_or(|old| old == hash),
                        "conflicting observations for source sequence",
                    )?;
                }
                e.insert(source)
            }
        };
        require(
            journal.source_stream == d.source_stream,
            "different observation source stream",
        )?;
        let index = journal
            .events
            .binary_search_by_key(&receipt.source_sequence, |e| e.sequence)
            .map_err(|_| "source sequence absent from observed journal")?;
        let e = &journal.events[index];
        require(
            e.decision_sha256 == r.decision.sha256
                && e.execution_id == d.execution_id
                && valid_id(&e.local_event_id)
                && (e.world, e.evaluation, e.shared, &e.arm, e.slot)
                    == (r.world, r.evaluation, r.shared, &r.arm, r.choice)
                && e.scene_sha256 == r.scene.sha256
                && e.history_sha256 == r.history.sha256,
            "observed event does not belong to this decision and environment",
        )?;
        require(
            e.before == scene.before,
            "observed before measurement differs from presented scene",
        )?;
        require(
            e.after == scene.after_by_slot[r.choice],
            "observed after measurement differs from selected bench action",
        )?;
        require(
            e.after.delta(e.before)
                == Some((receipt.material_gain, receipt.time_cost, receipt.body_cost)),
            "outcome differs from observed before/after measurements",
        )?;
        require(
            self.consumed
                .insert((journal.source_stream.clone(), e.sequence)),
            "source event counted twice",
        )
    }
}
pub fn verify(dir: &Path, sha: &str, bundle: &Path) -> Result<serde_json::Value> {
    let p = load(dir, sha)?;
    require(
        p.phase == Phase::Confirmation,
        "external rows require a confirmation registration",
    )?;
    let registered = fs::read(dir.join("qualification.json"))?;
    require(
        Some(digest(&registered)) == p.qualification_registry_sha256,
        "missing or unregistered qualification manifest",
    )?;
    verify_registry(&registered)?;
    let registry: Registry = serde_json::from_slice(&registered)?;
    for a in registry.arms.values() {
        for file in [
            &a.model,
            &a.config,
            &a.implementation,
            &a.independent_qualification,
        ] {
            require(!file.read(bundle)?.is_empty(), "empty system artifact")?;
        }
    }
    let rows: Vec<Row> = serde_json::from_slice(&fs::read(bundle.join("rows.json"))?)?;
    let mut required = BTreeSet::new();
    for u in p.units {
        for e in u.evaluations {
            for shared in [true, false] {
                for a in ARMS {
                    required.insert((u.world, e, shared, a.to_string()));
                }
            }
        }
    }
    let mut scenes = BTreeMap::new();
    let mut histories = BTreeMap::new();
    let mut history_sources = BTreeMap::new();
    let mut validated_decisions = BTreeSet::new();
    let mut executions = BTreeSet::new();
    let mut journals = Journals::default();
    for r in &rows {
        require(
            required.remove(&(r.world, r.evaluation, r.shared, r.arm.clone())),
            "duplicate or unregistered external row",
        )?;
        let s: Scene = serde_json::from_slice(&r.scene.read(bundle)?)?;
        require(
            (s.world, s.evaluation) == (r.world, r.evaluation),
            "scene belongs to a different evaluation",
        )?;
        require(
            s.opportunities.each_ref().map(|o| o.slot) == order(r.evaluation),
            "candidate order differs from registration",
        )?;
        let first = &s.opportunities[0];
        require(
            s.opportunities.iter().all(|o| {
                o.legal
                    && o.time_cost > 0
                    && (o.material_gain, o.time_cost, o.body_cost)
                        == (first.material_gain, first.time_cost, first.body_cost)
            }),
            "unequal or unavailable opportunities",
        )?;
        let (scene_hash, measurements) = match scenes.entry((r.world, r.evaluation)) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert((r.scene.sha256.clone(), s.measurements(bundle)?))
            }
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
        };
        require(
            *scene_hash == r.scene.sha256,
            "paired current scenes or budgets differ",
        )?;
        let history: History = serde_json::from_slice(&r.history.read(bundle)?)?;
        require(
            (history.world, history.shared) == (r.world, r.shared),
            "history belongs to a different condition",
        )?;
        require(
            histories
                .entry((r.world, r.shared))
                .or_insert_with(|| r.history.sha256.clone())
                == &r.history.sha256,
            "history replaced between arms or evaluation seeds",
        )?;
        let capture = match history_sources.entry((r.world, r.shared)) {
            std::collections::btree_map::Entry::Vacant(e) => e.insert(HistoryCapture::read(
                &history.recorded_history.read(bundle)?,
                history.recorded_history.sha256,
                &measurements.present,
                r.shared,
            )?),
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
        };
        require(
            capture.world.state == measurements.present,
            "presented state differs between evaluations of the history",
        )?;
        let d: Decision = serde_json::from_slice(&r.decision.read(bundle)?)?;
        let system = &registry.arms[&r.arm];
        require(
            d.registration_sha256 == sha
                && d.model_sha256 == system.model.sha256
                && d.config_sha256 == system.config.sha256
                && d.implementation_sha256 == system.implementation.sha256
                && d.qualification_sha256 == system.independent_qualification.sha256,
            "decision does not identify the registered system",
        )?;
        require(
            validated_decisions.insert(r.decision.sha256.clone())
                && valid_id(&d.execution_id)
                && valid_id(&d.source_stream)
                && executions.insert(d.execution_id.clone())
                && (d.world, d.evaluation, d.shared, &d.arm, d.first_slot)
                    == (r.world, r.evaluation, r.shared, &r.arm, r.choice)
                && d.scene_sha256 == r.scene.sha256
                && d.history_sha256 == r.history.sha256,
            "decision receipt linkage mismatch",
        )?;
        require(
            d.tokens <= s.token_cap
                && d.retrievals <= s.retrieval_cap
                && d.elapsed_ms <= s.deadline_ms,
            "decision exceeded registered scene budget",
        )?;
        let received: Receipt = serde_json::from_slice(&r.outcome.read(bundle)?)?;
        require(
            received.decision_sha256 == r.decision.sha256
                && received.slot == r.choice
                && r.choice < 3,
            "unbound action outcome",
        )?;
        journals.check(bundle, r, &d, &received, measurements)?;
        require(
            (
                received.material_gain,
                received.time_cost,
                received.body_cost,
            ) == (first.material_gain, first.time_cost, first.body_cost),
            "outcome differs from matched benefit/cost",
        )?;
    }
    require(required.is_empty(), "missing registered external rows")?;
    let mut pairs = Vec::new();
    for ((w, shared), capture) in &history_sources {
        if *shared {
            pairs.push(
                capture.pair(
                    history_sources
                        .get(&(*w, false))
                        .ok_or("missing parallel history")?,
                    *w,
                )?,
            );
        }
    }
    Ok(
        json!({"external_rows_structurally_verified":rows.len(),"observed_source_events":journals.consumed.len(),"observation_journals":journals.cache.len(),
            "registration_sha256":sha,"qualification_registry_sha256":digest(&registered),"intake_profile":"F-HOME-02/4","matched_history_pairs":pairs,
            "qualified_execution":"requires independent provenance review","official_R09":"NOT_RUN"}),
    )
}

#[cfg(test)]
mod tests;
