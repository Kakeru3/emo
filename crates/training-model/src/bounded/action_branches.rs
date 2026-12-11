//! Frozen, prospective evaluation. Prefix encoding and outcome generation
//! have separate entry points and data types.
use super::super::*;
use super::native::{Frozen, MODEL_MANIFEST, WEIGHTS};
use cycle_encoder::{digest, sha, source::BoundedPrefix};
use emo_training_data::{Action, HORIZONS, ObservedWorld, STEP_MS};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

pub const REGISTER: &[u8] = include_bytes!("../../profiles/bounded-action-branches-v1.md");
pub const PLAN: &str = "80a4e2abcac56049310498eca38b508d042058bbbff09fbf4616b9e0bad8a9c1";
const HISTORIES: [u32; 2] = [18, 28];
const TICKS: [u64; 3] = [99, 599, 1199];
const ACTIONS: [Action; 2] = [Action::Eat, Action::Rest];
const ISSUE: &str = "issued.json";
const ACTUAL: &str = "observed.json";

fn write<T: Serialize>(dir: &Path, name: &str, value: &T) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(err)?;
    fs::write(dir.join(name), &bytes).map_err(err)?;
    Ok(sha(&bytes))
}
fn read<T: DeserializeOwned>(dir: &Path, name: &str, expected: &str) -> Result<T> {
    let bytes = fs::read(dir.join(name)).map_err(err)?;
    if sha(&bytes) != expected {
        return Err(format!("digest mismatch: {name}"));
    }
    serde_json::from_slice(&bytes).map_err(err)
}
fn registered(path: &Path) -> Result<()> {
    if sha(REGISTER) != PLAN || fs::read(path.join("registration.md")).map_err(err)? != REGISTER {
        return Err("wrong pre-registration".into());
    }
    Ok(())
}
pub fn register(path: &Path) -> Result<String> {
    if sha(REGISTER) != PLAN {
        return Err("registration changed".into());
    }
    publish(path, |dir| {
        fs::write(dir.join("registration.md"), REGISTER).map_err(err)?;
        Ok(PLAN.into())
    })
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ActionForecast {
    pub action: Action,
    pub transition_sha256: String,
    pub outputs: [f32; 30],
}
/// Evaluate candidates after one shared completed observation. No hypothetical
/// outcome is an input, and no recurrent clock advances during branching.
fn forecasts(
    model: &Model,
    device: &Device,
    state: &Forward,
    current: &Observation,
    actions: &[Action],
) -> Result<Vec<ActionForecast>> {
    let h = state.joint();
    actions
        .iter()
        .map(|&action| {
            let t = model.transition(h.clone(), action, device);
            let latent = values(t.clone());
            if latent.len() != 2048 || !latent.iter().all(|v| v.is_finite()) {
                return Err("invalid transition".into());
            }
            let mut hash = Sha256::new();
            for value in latent {
                hash.update(value.to_le_bytes());
            }
            let prediction = model.predictions(h.clone(), t);
            let outputs: [f32; 30] = values(readout(prediction, current, device))
                .try_into()
                .map_err(|_| "invalid head width")?;
            if !outputs
                .iter()
                .enumerate()
                .all(|(i, x)| x.is_finite() && (i % 6 >= 3 || (0.0..=1.).contains(x)))
            {
                return Err("invalid prediction".into());
            }
            Ok(ActionForecast {
                action,
                transition_sha256: format!("{:x}", hash.finalize()),
                outputs,
            })
        })
        .collect()
}

/// A read-only prospective operator on the registered bounded model. The same
/// prefix can support any candidate list or observation tick in a bounded
/// study history. Study registration restricts its scored calls separately.
pub struct Prospective<'a> {
    frozen: &'a Frozen,
    prefix: BoundedPrefix,
    state: Forward,
    current: Option<(Observation, cycle_encoder::Verified)>,
}
impl<'a> Prospective<'a> {
    pub fn new(frozen: &'a Frozen, spec: Spec) -> Result<Self> {
        Ok(Self {
            frozen,
            prefix: BoundedPrefix::new(spec)?,
            state: Forward::new(Profile::Full, frozen.parts().1),
            current: None,
        })
    }
    pub fn advance(&mut self) -> Result<()> {
        let (model, d) = self.frozen.parts();
        let (input, source) = self.prefix.advance()?;
        let encoded = Encoder::encode_with(&model.encoder, &source, Mode::MaskCurrentReceipt, d)?;
        self.state
            .step_encoded(&RecurrentPass::inference(model, d), encoded.vector());
        self.current = Some((input, source));
        Ok(())
    }
    pub fn predict(&self, actions: &[Action]) -> Result<Vec<ActionForecast>> {
        let (model, d) = self.frozen.parts();
        let (current, _) = self.current.as_ref().ok_or("no completed observation")?;
        forecasts(model, d, &self.state, current, actions)
    }
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Origin {
    history: u32,
    tick: u64,
    sim_ms: u64,
    input: Observation,
    snapshot_sha256: String,
    world_sha256: String,
    state_sha256: String,
    forecasts: Vec<ActionForecast>,
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Issued {
    registration_sha256: String,
    manifest_sha256: String,
    weights_sha256: String,
    origins: Vec<Origin>,
}
fn state_name(h: u32, t: u64) -> String {
    format!("state-{h}-{t}.json")
}
fn input_name(h: u32, t: u64) -> String {
    format!("snapshot-{h}-{t}.json")
}
fn world_name(h: u32, t: u64) -> String {
    format!("world-{h}-{t}.json")
}
fn issue_to(frozen: &Frozen, dir: &Path) -> Result<String> {
    let mut origins = Vec::new();
    for history in HISTORIES {
        let spec = spec(Kind::Long, history);
        if spec.split() != Split::Validation {
            return Err("wrong split".into());
        }
        let mut op = Prospective::new(frozen, spec)?;
        for tick in 1..=TICKS[2] {
            op.advance()?;
            if !TICKS.contains(&tick) {
                continue;
            }
            let (input, source) = op.current.as_ref().ok_or("missing present")?;
            let snapshot_sha256 = write(dir, &input_name(history, tick), source.snapshot())?;
            let world_sha256 = write(dir, &world_name(history, tick), op.prefix.world())?;
            let state_sha256 = write(dir, &state_name(history, tick), &op.state.save())?;
            let forecasts = op.predict(&ACTIONS)?;
            origins.push(Origin {
                history,
                tick,
                sim_ms: tick * STEP_MS,
                input: input.clone(),
                snapshot_sha256,
                world_sha256,
                state_sha256,
                forecasts,
            });
        }
    }
    write(
        dir,
        ISSUE,
        &Issued {
            registration_sha256: PLAN.into(),
            manifest_sha256: MODEL_MANIFEST.into(),
            weights_sha256: WEIGHTS.into(),
            origins,
        },
    )
}
pub fn issue(model: &Path, run: &Path) -> Result<String> {
    registered(run)?;
    let frozen = Frozen::load(model)?;
    publish(&run.join("issued"), |dir| issue_to(&frozen, dir))
}
fn custody(run: &Path, issued_sha: &str) -> Result<Issued> {
    registered(run)?;
    let dir = run.join("issued");
    let receipt: Issued = read(&dir, ISSUE, issued_sha)?;
    if receipt.registration_sha256 != PLAN
        || receipt.manifest_sha256 != MODEL_MANIFEST
        || receipt.weights_sha256 != WEIGHTS
        || receipt.origins.len() != HISTORIES.len() * TICKS.len()
    {
        return Err("unexpected issue profile".into());
    }
    for (origin, (h, t)) in receipt
        .origins
        .iter()
        .zip(HISTORIES.into_iter().flat_map(|h| TICKS.map(|t| (h, t))))
    {
        if (origin.history, origin.tick, origin.sim_ms) != (h, t, t * STEP_MS)
            || !origin.forecasts.iter().map(|f| f.action).eq(ACTIONS)
        {
            return Err("unexpected timing or actions".into());
        }
        for (name, expected) in [
            (input_name(h, t), &origin.snapshot_sha256),
            (world_name(h, t), &origin.world_sha256),
            (state_name(h, t), &origin.state_sha256),
        ] {
            if file_hash(&dir.join(name))? != *expected {
                return Err("corrupt predecision source".into());
            }
        }
    }
    Ok(receipt)
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Branch {
    request: Action,
    issued_ticks: Vec<Observation>,
    endpoints: Vec<Observation>,
    subsequent_counts: [u64; 6],
    trajectory_sha256: String,
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Measured {
    history: u32,
    tick: u64,
    world_sha256: String,
    branches: Vec<Branch>,
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Observed {
    issued_sha256: String,
    origins: Vec<Measured>,
}
fn branch(mut world: ObservedWorld, request: Action) -> Result<Branch> {
    let mut issued_ticks = Vec::new();
    let mut endpoints = Vec::new();
    let mut subsequent_counts = [0; 6];
    let mut hash = Sha256::new();
    for dt in 1..=HORIZONS[4] {
        let input = world
            .advance((dt <= 10).then_some(request))
            .ok_or("short evaluation world")?;
        if dt <= 10 {
            if input.action != request {
                return Err("request not issued".into());
            }
            issued_ticks.push(input.clone());
        } else {
            subsequent_counts[action_index(input.action)] += 1;
        }
        if HORIZONS.contains(&dt) {
            endpoints.push(input.clone());
        }
        let bytes = serde_json::to_vec(&input).map_err(err)?;
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    Ok(Branch {
        request,
        issued_ticks,
        endpoints,
        subsequent_counts,
        trajectory_sha256: format!("{:x}", hash.finalize()),
    })
}
fn observed(issued: &Issued, issued_sha: &str) -> Result<Observed> {
    let mut origins = Vec::new();
    for origin in &issued.origins {
        let mut world = ObservedWorld::new(spec(Kind::Long, origin.history))?;
        let mut last = None;
        for _ in 0..origin.tick {
            last = world.advance(None);
        }
        if last.as_ref() != Some(&origin.input) || digest(&world) != origin.world_sha256 {
            return Err("origin world differs from recorded source".into());
        }
        let branches = ACTIONS
            .into_iter()
            .map(|a| branch(world.clone(), a))
            .collect::<Result<_>>()?;
        origins.push(Measured {
            history: origin.history,
            tick: origin.tick,
            world_sha256: origin.world_sha256.clone(),
            branches,
        });
    }
    Ok(Observed {
        issued_sha256: issued_sha.into(),
        origins,
    })
}
pub fn observe(run: &Path, issued_sha: &str) -> Result<String> {
    let issued = custody(run, issued_sha)?;
    publish(&run.join("observed"), |dir| {
        write(dir, ACTUAL, &observed(&issued, issued_sha)?)
    })
}

fn body(o: &Observation) -> [Option<f64>; 2] {
    [o.nutrition, o.fatigue].map(|n| n.map(|n| f64::from(n) / 1000.))
}
fn burden([n, f]: [Option<f64>; 2]) -> Option<f64> {
    Some(body_life::physiology::nutrition_deficit(n?) + 0.4 * f?.powi(2))
}
fn rank(eat: f64, rest: f64) -> &'static str {
    if eat < rest {
        "eat"
    } else if rest < eat {
        "rest"
    } else {
        "tie"
    }
}
#[derive(Default, Serialize)]
struct Score {
    pairs: usize,
    error_sum: f64,
    persistence_pairs: usize,
    matched_model_error_sum: f64,
    persistence_error_sum: f64,
}
impl Score {
    fn add(&mut self, predicted: f64, actual: Option<f64>, current: Option<f64>) {
        if let Some(value) = actual {
            self.pairs += 1;
            self.error_sum += (predicted - value).abs();
            if current.is_some() {
                self.persistence_pairs += 1;
                self.matched_model_error_sum += (predicted - value).abs();
                self.persistence_error_sum += value.abs();
            }
        }
    }
}
fn summarize(issued: &Issued, actual: &Observed) -> Result<serde_json::Value> {
    let mut rows = vec![];
    let mut scores: [[Score; 2]; 5] = Default::default();
    let (mut complete, mut same, mut predicted_ties, mut actual_ties, mut persistence_correct) =
        (0, 0, 0, 0, 0);
    for (o, y) in issued.origins.iter().zip(&actual.origins) {
        let before = body(&o.input);
        let mut horizons = Vec::new();
        for (i, ticks) in HORIZONS.iter().enumerate() {
            let endpoint = [
                body(&y.branches[0].endpoints[i]),
                body(&y.branches[1].endpoints[i]),
            ];
            let forecast = o
                .forecasts
                .iter()
                .map(|f| [f64::from(f.outputs[i * 6]), f64::from(f.outputs[i * 6 + 1])])
                .collect::<Vec<_>>();
            if i >= 3
                && o.forecasts[0].outputs[i * 6..i * 6 + 6]
                    != o.forecasts[1].outputs[i * 6..i * 6 + 6]
            {
                return Err("long head changed across identical h".into());
            }
            let contrast: [f64; 2] = std::array::from_fn(|c| forecast[0][c] - forecast[1][c]);
            let actual_contrast: [Option<f64>; 2] = std::array::from_fn(|c| {
                endpoint[0][c]
                    .zip(endpoint[1][c])
                    .map(|(eat, rest)| eat - rest)
            });
            for c in 0..2 {
                scores[i][c].add(contrast[c], actual_contrast[c], before[c]);
            }
            let mut ranking = None;
            if i == 0 {
                let predicted = rank(
                    burden(forecast[0].map(Some)).ok_or("missing forecast")?,
                    burden(forecast[1].map(Some)).ok_or("missing forecast")?,
                );
                let measured = burden(endpoint[0])
                    .zip(burden(endpoint[1]))
                    .map(|(a, b)| rank(a, b));
                if burden(before).is_some()
                    && let Some(observed) = measured
                {
                    complete += 1;
                    same += usize::from(predicted == observed);
                    predicted_ties += usize::from(predicted == "tie");
                    actual_ties += usize::from(observed == "tie");
                    persistence_correct += usize::from(observed == "tie");
                    ranking =
                        Some(json!({"model":predicted,"measured":observed,"persistence":"tie"}));
                }
            }
            horizons.push(json!({"seconds":ticks*STEP_MS/1000,"forecast_eat_rest":forecast,"observed_eat_rest":endpoint,
            "forecast_eat_minus_rest":contrast,"observed_eat_minus_rest":actual_contrast,
            "persistence_eat_and_rest":before,"complete_one_second_rank":ranking}));
        }
        rows.push(
            json!({"history":o.history,"tick":o.tick,"origin_body":before,"horizons":horizons}),
        );
    }
    Ok(
        json!({"registration_sha256":PLAN,"candidate_weights_sha256":WEIGHTS,"observed_issued_sha256":actual.issued_sha256,
    "columns":["nutrition","fatigue"],"scores_in_horizon_order":scores,"opportunities":rows,
    "one_second_rank":{"complete":complete,"missing":issued.origins.len()-complete,"agreement_including_ties":same,
        "predicted_ties":predicted_ties,"measured_ties":actual_ties,"persistence_agreement":persistence_correct},
    "status":"bounded synthetic prospective evaluation; no calibration, qualification or LIVE adoption"}),
    )
}
pub fn verify(model: &Path, run: &Path, issue_sha: &str, observed_sha: &str) -> Result<String> {
    let issued = custody(run, issue_sha)?;
    let actual: Observed = read(&run.join("observed"), ACTUAL, observed_sha)?;
    let replayed = observed(&issued, issue_sha)?;
    if actual != replayed || digest(&replayed) != observed_sha {
        return Err("observations differ from the registered physical branches".into());
    }
    let frozen = Frozen::load(model)?;
    let tmp = tempfile::tempdir_in(run).map_err(err)?;
    if issue_to(&frozen, tmp.path())? != issue_sha {
        return Err("cold prefix re-issue mismatch".into());
    }
    let (model, d) = frozen.parts();
    for o in &issued.origins {
        let saved: SavedForward = read(
            &run.join("issued"),
            &state_name(o.history, o.tick),
            &o.state_sha256,
        )?;
        let restored = Forward::restore(saved, Profile::Full, o.tick, d)?;
        if forecasts(model, d, &restored, &o.input, &ACTIONS)? != o.forecasts {
            return Err("restored latent re-issue mismatch".into());
        }
    }
    let mut report = summarize(&issued, &actual)?;
    report["observed_sha256"] = json!(observed_sha);
    report["restored_and_prefix_reissued_origins"] = json!(issued.origins.len());
    publish(&run.join("verified"), |dir| {
        write(dir, "report.json", &report)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paired_support_keeps_missing_baseline_and_actual_separate() {
        let mut s = Score::default();
        s.add(0.25, None, Some(0.1));
        s.add(0.25, Some(-0.5), None);
        s.add(0.25, Some(0.0), Some(0.1));
        assert_eq!((s.pairs, s.error_sum), (2, 1.0));
        assert_eq!(
            (
                s.persistence_pairs,
                s.matched_model_error_sum,
                s.persistence_error_sum
            ),
            (1, 0.25, 0.0)
        );
        assert_eq!(rank(0.25, 0.25), "tie");
        assert_eq!(burden([Some(0.8), None]), None);
        assert_eq!(burden([Some(0.8), Some(1.0)]), Some(0.4));
    }
}
