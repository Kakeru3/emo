//! Issue forecasts from the prefix before the independent observation process opens a fork.
use super::*;
use cycle_encoder::{
    model::{Encoder, Mode},
    source::{
        CycleStream,
        single_request::{Prefix, VALIDATION_SEED, registered_origin},
    },
};
use emo_training_data::{Kind, Spec};
use serde::de::DeserializeOwned;
use std::path::PathBuf;

mod metrics;

pub const H8_REPORT: &str = "0d6481e6c38a405bb8a3177e93d137e3712fc5dbb984d8eec4d4b810fd52d7af";
pub const H8_FIT: &str = "2e39d6913d48292352ad3dba5c62cc0ba5c138d3df45d2e34ef7c03daf025ade";
const FAMILIES: [u32; 4] = [8, 18, 28, 38];
const ACTIONS: [Action; 2] = [Action::Eat, Action::Rest];
const METHODS: [&str; 5] = [
    "correct",
    "correspondence_control",
    "frozen_parent",
    "persistence",
    "train_request_mean_delta",
];

pub fn h8_prefix(archive: &Path) -> Result<PathBuf> {
    let dir = std::env::var_os("EMO_SINGLE_REQUEST_H8_PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| archive.parent().unwrap_or(archive).join("scores"));
    for (name, expected) in [("report.json", H8_REPORT), ("train-only.json", H8_FIT)] {
        if file_hash(&dir.join(name))? != expected {
            return Err(format!("wrong registered H8 {name}"));
        }
    }
    Ok(dir)
}

pub struct Evaluation<'a> {
    pub archive: &'a Path,
    pub run: &'a Path,
    pub seal: &'a str,
    pub out: &'a Path,
}

fn write<T: Serialize>(dir: &Path, name: &str, value: &T) -> Result<String> {
    publish(&dir.join(name), |stage| {
        record(&stage.join("record.json"), value)
    })
}
fn checked<T: DeserializeOwned>(dir: &Path, name: &str, expected: &str) -> Result<T> {
    let bytes = fs::read(dir.join(name).join("record.json")).map_err(err)?;
    if cycle_encoder::sha(&bytes) != expected {
        return Err(format!("wrong {name} receipt"));
    }
    serde_json::from_slice(&bytes).map_err(err)
}
fn digest<T: Serialize>(value: &T) -> Result<String> {
    Ok(cycle_encoder::sha(&serde_json::to_vec(value).map_err(err)?))
}
pub fn bind(ctx: &Evaluation<'_>) -> Result<String> {
    h8_prefix(ctx.archive)?;
    open_seal(ctx.archive, ctx.run, ctx.seal)?;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(err)?
        .as_millis() as u64;
    write(ctx.out, "evaluator", &binding(ctx, time)?)
}
pub(super) fn sources() -> Value {
    let sha = cycle_encoder::sha;
    json!({"operator":sha(include_bytes!("evaluation.rs")),"scoring":sha(include_bytes!("evaluation/metrics.rs")),
        "cli":sha(include_bytes!("../bin/single-request-evaluate.rs")),"calibration":sha(include_bytes!("../audit/metrics.rs")),
        "baseline":sha(include_bytes!("../audit/baseline.rs"))})
}
fn binding(ctx: &Evaluation<'_>, time: u64) -> Result<Value> {
    Ok(
        json!({"format":"emo.single-request.evaluator.v1","seal_sha256":ctx.seal,
        "utc_unix_ms_before_validation":time,"evaluator_sha256":file_hash(Path::new("/proc/self/exe"))?,
        "evaluation_sources":sources(),
        "h8_prefix_report_sha256":H8_REPORT,"h8_trainfit_sha256":H8_FIT,"protocol_sha256":cycle_encoder::sha(DESIGN),
        "seed":VALIDATION_SEED,"families":FAMILIES,"predictors":METHODS,"test_access":false,"qualification":"NOT_QUALIFIED"}),
    )
}
fn open(ctx: &Evaluation<'_>, bound: &str) -> Result<Sealed> {
    let saved: Value = checked(ctx.out, "evaluator", bound)?;
    let time = saved["utc_unix_ms_before_validation"]
        .as_u64()
        .ok_or("missing evaluator binding time")?;
    if saved != binding(ctx, time)? {
        return Err("evaluator registration changed".into());
    }
    h8_prefix(ctx.archive)?;
    open_seal(ctx.archive, ctx.run, ctx.seal)
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Key {
    family: u32,
    tick: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Forecast {
    key: Key,
    snapshot_sha256: String,
    input512_sha256: String,
    hidden_and_pools_sha256: String,
    current: [Option<u16>; 2],
    // Predictor, request (Eat/Rest), body (nutrition/fatigue); normalized units.
    body: [[[Option<f64>; 2]; 2]; 5],
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Issued {
    evaluator_sha256: String,
    origins: Vec<Forecast>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    tick: u64,
    input: Observation,
    snapshot_sha256: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Outcomes {
    key: Key,
    origin_snapshot_sha256: String,
    branches: [Vec<Step>; 2],
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observed {
    issue_sha256: String,
    origins: Vec<Outcomes>,
}

fn current(o: &Observation) -> [Option<u16>; 2] {
    [o.nutrition, o.fatigue]
}
fn normalized(v: Option<u16>) -> Option<f64> {
    v.map(|n| f64::from(n) / 1000.)
}
fn forecast(
    m: &Model,
    h: &Tensor<2>,
    request: Action,
    o: &Observation,
    d: &Device,
) -> Result<[f32; 30]> {
    let raw = m.predictions(h.clone(), m.transition(h.clone(), request, d));
    let y = values(bounded::readout(raw, o, d));
    if y.iter().any(|v| !v.is_finite()) {
        return Err("nonfinite model forecast".into());
    }
    y.try_into().map_err(|_| "wrong output width".into())
}
fn issue_all(sealed: &Sealed, bound: &str) -> Result<Issued> {
    let device = Device::flex();
    // R, the input projection and pooling are frozen and shared by the three models.
    let recurrent = &sealed.models[2];
    let pass = RecurrentPass::inference(recurrent, &device);
    let mut origins = Vec::with_capacity(64);
    for family in FAMILIES {
        let mut prefix = Prefix::new(Spec::standard(Kind::Long, family, VALIDATION_SEED))?;
        let mut state = Forward::new(Profile::Full, &device);
        for tick in 1..=799 {
            let (input, snapshot) = prefix.advance()?;
            let vector = Encoder::encode_with(
                &recurrent.encoder,
                &snapshot,
                Mode::MaskCurrentReceipt,
                &device,
            )?
            .vector();
            let witness = registered_origin(tick)
                .then(|| digest(&values(vector.clone())))
                .transpose()?;
            state.step_encoded(&pass, vector);
            let Some(input512_sha256) = witness else {
                continue;
            };
            let h = state.joint();
            let x = current(&input);
            let mut body = [[[None; 2]; 2]; 5];
            for (i, request) in ACTIONS.into_iter().enumerate() {
                for (j, m) in sealed.models.iter().enumerate() {
                    let y = forecast(m, &h, request, &input, &device)?;
                    body[j][i] = [Some(f64::from(y[0])), Some(f64::from(y[1]))];
                }
                body[3][i] = x.map(normalized);
                body[4][i] = std::array::from_fn(|k| {
                    normalized(x[k])
                        .zip(sealed.mean_delta[i][k])
                        .map(|(x, delta)| (x + delta).clamp(0., 1.))
                });
            }
            origins.push(Forecast {
                key: Key { family, tick },
                snapshot_sha256: digest(snapshot.snapshot())?,
                input512_sha256,
                hidden_and_pools_sha256: digest(&state.save())?,
                current: x,
                body,
            });
        }
    }
    Ok(Issued {
        evaluator_sha256: bound.to_owned(),
        origins,
    })
}
pub fn issue(ctx: &Evaluation<'_>, bound: &str) -> Result<String> {
    let sealed = open(ctx, bound)?;
    write(ctx.out, "issued", &issue_all(&sealed, bound)?)
}
fn trace(prefix: &Prefix, origin: u64, a: Action) -> Result<Vec<Step>> {
    let mut branch = prefix.fork(a)?;
    let mut result = Vec::with_capacity(10);
    for dt in 1..=10 {
        let (input, snapshot) = branch.advance()?;
        if dt == 1 && input.action != a {
            return Err("first request did not reach branch".into());
        }
        result.push(Step {
            tick: origin + dt,
            input,
            snapshot_sha256: digest(snapshot.snapshot())?,
        });
    }
    Ok(result)
}
fn verified_forecasts(sealed: &Sealed, bound: &str, issued: &str) -> Result<Issued> {
    let original = issue_all(sealed, bound)?;
    verify_value(
        &original,
        issued,
        "stored forecasts differ from frozen prefix and model",
    )?;
    Ok(original)
}

fn verify_value<T: Serialize>(value: &T, expected: &str, reason: &str) -> Result<()> {
    if cycle_encoder::sha(&serde_json::to_vec_pretty(value).map_err(err)?) != expected {
        return Err(reason.into());
    }
    Ok(())
}

fn observed_from(stored: &Issued, issued: &str) -> Result<Observed> {
    let mut origins = Vec::new();
    for family in FAMILIES {
        let mut prefix = Prefix::new(Spec::standard(Kind::Long, family, VALIDATION_SEED))?;
        for tick in 1..=799 {
            let (_, source) = prefix.advance()?;
            if !registered_origin(tick) {
                continue;
            }
            let f = stored
                .origins
                .get(origins.len())
                .ok_or("missing issued forecast")?;
            let key = Key { family, tick };
            let origin_snapshot_sha256 = digest(source.snapshot())?;
            if f.key != key || f.snapshot_sha256 != origin_snapshot_sha256 {
                return Err("fork prefix differs from issued origin".into());
            }
            origins.push(Outcomes {
                key,
                origin_snapshot_sha256,
                branches: [
                    trace(&prefix, tick, Action::Eat)?,
                    trace(&prefix, tick, Action::Rest)?,
                ],
            });
        }
    }

    Ok(Observed {
        issue_sha256: issued.to_owned(),
        origins,
    })
}

pub fn observe(ctx: &Evaluation<'_>, bound: &str, issued: &str) -> Result<String> {
    let sealed = open(ctx, bound)?;
    let _: Issued = checked(ctx.out, "issued", issued)?;
    let forecasts = verified_forecasts(&sealed, bound, issued)?;
    write(ctx.out, "observed", &observed_from(&forecasts, issued)?)
}
pub fn score(ctx: &Evaluation<'_>, bound: &str, issued: &str, observed: &str) -> Result<String> {
    let sealed = open(ctx, bound)?;
    let predictions: Issued = checked(ctx.out, "issued", issued)?;
    let outcomes: Observed = checked(ctx.out, "observed", observed)?;
    if predictions.evaluator_sha256 != bound || outcomes.issue_sha256 != issued {
        return Err("score inputs belong to different stages".into());
    }
    let recomputed = verified_forecasts(&sealed, bound, issued)?;
    verify_value(
        &observed_from(&predictions, issued)?,
        observed,
        "observed endpoints or receipt history differ from the issued source",
    )?;
    let report = metrics::report(&recomputed, &outcomes)?;
    write(
        ctx.out,
        "scores",
        &json!({"evaluator_sha256":bound,"seal_sha256":ctx.seal,"issued_sha256":issued,
       "observed_sha256":observed,"report":report,"qualification":"NOT_QUALIFIED","live_authority":false}),
    )
}
/// Stream the registered historical regression extent only after the evaluation chain.
pub fn known_h8(
    ctx: &Evaluation<'_>,
    bound: &str,
    score_hash: &str,
    mut take: impl FnMut(&Row, &[[f32; 30]; 3]) -> Result<()>,
) -> Result<()> {
    let sealed = open(ctx, bound)?;
    let scores: Value = checked(ctx.out, "scores", score_hash)?;
    if scores["evaluator_sha256"] != bound || scores["seal_sha256"] != ctx.seal {
        return Err("unexpected scored lineage".into());
    }
    let plan = campaign::Plan::registered()?;
    if plan.validation_origins != 36000
        || plan.validation_long != 8
        || plan.validation_seed != 930829
    {
        return Err("unknown H8 profile".into());
    }
    let source =
        CycleStream::campaign_validation_v1(Spec::standard(Kind::Long, 8, plan.validation_seed))?;
    let device = Device::flex();
    let model = &sealed.models[2];
    let mut state = Forward::new(Profile::Full, &device);
    let pass = RecurrentPass::inference(model, &device);
    let mut count = 0;
    for x in source.take(36000) {
        let (row, snapshot) = x?;
        count += 1;
        if row.tick != count {
            return Err("H8 tick discontinuity".into());
        }
        if count == 1 {
            cycle_encoder::verify(snapshot.snapshot())?;
        }
        let input =
            Encoder::encode_with(&model.encoder, &snapshot, Mode::MaskCurrentReceipt, &device)?
                .vector();
        state.step_encoded(&pass, input);
        let h = state.joint();
        let mut output = [[0.; 30]; 3];
        for (dest, m) in output.iter_mut().zip(&sealed.models) {
            *dest = forecast(m, &h, row.input.action, &row.input, &device)?;
        }
        if (18..30).any(|j| {
            output[0][j].to_bits() != output[2][j].to_bits()
                || output[1][j].to_bits() != output[2][j].to_bits()
        }) {
            return Err("frozen long readout differs".into());
        }
        take(&row, &output)?;
    }
    if count != 36000 {
        return Err("incomplete H8 regression".into());
    }
    Ok(())
}
pub fn finish_h8(ctx: &Evaluation<'_>, result: &Value) -> Result<String> {
    write(ctx.out, "known-h8", result)
}

#[cfg(test)]
mod trace_tests {
    use super::*;

    #[test]
    fn train_only_traces_bind_first_request_endpoint_masks_and_clock() {
        let mut prefix = Prefix::new(Spec::standard(Kind::Long, 0, 713)).unwrap();
        for tick in 1..=399 {
            prefix.advance().unwrap();
            if ![98, 99, 199, 399].contains(&tick) {
                continue;
            }
            let mut eat = trace(&prefix, tick, Action::Eat).unwrap();
            let rest = trace(&prefix, tick, Action::Rest).unwrap();
            assert_eq!(eat.len(), 10);
            assert_eq!(rest.len(), 10);
            assert_eq!(eat[0].input.action, Action::Eat);
            assert_eq!(rest[0].input.action, Action::Rest);
            let endpoints = [current(&eat[9].input), current(&rest[9].input)];
            match tick {
                98 => assert_eq!(endpoints[0], endpoints[1]),
                99 => assert_eq!(
                    [eat[0].input.receipt, rest[0].input.receipt],
                    [Some(false); 2]
                ),
                199 => assert_eq!([endpoints[0][1], endpoints[1][1]], [None; 2]),
                399 => assert_eq!(endpoints, [[Some(630), Some(273)], [Some(616), Some(260)]]),
                _ => unreachable!(),
            }
            let target = cycle_encoder::sha(&serde_json::to_vec_pretty(&eat).unwrap());
            verify_value(&eat, &target, "wrong trace").unwrap();
            eat[9].tick += 1;
            assert!(verify_value(&eat, &target, "wrong trace").is_err());
            eat[9].tick -= 1;
            eat[9].input.nutrition = Some(999);
            assert!(verify_value(&eat, &target, "wrong endpoint").is_err());
        }
    }
}
