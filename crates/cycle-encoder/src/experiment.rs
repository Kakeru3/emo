use crate::{
    model::{Encoder, Mode, attention, tensor},
    source::{self, History},
    *,
};
use burn::{
    module::Module,
    optim::{AdamWConfig, GradientsParams},
    tensor::{Device, Tensor},
};
use emo_training_data::{Kind, Spec, Split, Stream};
use serde_json::{Value, json};
use std::{fs, path::Path};

const TRAIN: [u32; 5] = [0, 71, 132, 173, 184];
const VALIDATION: [u32; 5] = [8, 78, 138, 178, 188];
const EPOCHS: usize = 2;
const BATCH: usize = 8;
const LR: f64 = 0.003;
const FILES: [&str; 7] = [
    "model.bpk",
    "profile.json",
    "workspace.json",
    "synthetic.json",
    "workspace-replay.json",
    "synthetic-replay.json",
    "study.json",
];
const ARCH: &str = "emo.cycle512.flex.single-fast.v1";
fn config() -> Value {
    json!({"architecture":ARCH,"backend":"burn-0.22.1-flex-f32","status":"research_candidate","train":TRAIN,"validation":VALIDATION,"dataset_seed":source::SEED,"model_seed":713,"ticks":240,"stride":20,"label_offset_ticks":10,"epochs":EPOCHS,"batch_size":BATCH,"optimizer":"AdamW-default","lr":LR,"origin":"zero_prior","fast_dt_ms":100,"tau_s":2,"schema":sha(PROFILE),"vocabulary":digest(&VOCAB)})
}
struct Example {
    input: Verified,
    label: f32,
    current: Option<f32>,
}
fn examples(ids: &[u32], split: Split) -> Result<Vec<Example>> {
    let mut out = vec![];
    for &id in ids {
        let spec = Spec::standard(Kind::Short, id, source::SEED);
        if spec.split() != split {
            return Err("history family/split mismatch".into());
        }
        let mut state = History::new(id);
        for row in Stream::new(spec)?.take(240) {
            let input = state.observe(row.tick, row.sim_ms, &row.input)?;
            if !row.tick.is_multiple_of(20) {
                continue;
            }
            let future = &row.future[0];
            if future.offset_ticks != 10 {
                return Err("wrong horizon".into());
            }
            if let Some(label) = future.observed.as_ref().and_then(|t| t.nutrition) {
                out.push(Example {
                    input,
                    label: f32::from(label) / 1000.,
                    current: row.input.nutrition.map(|n| f32::from(n) / 1000.),
                });
            }
        }
    }
    Ok(out)
}
fn forecast_batch(m: &Encoder, b: &[Example], mode: Mode, d: &Device) -> Result<Tensor<2>> {
    let x = b
        .iter()
        .map(|r| m.encode(&r.input, mode, d).map(|e| e.vector()))
        .collect::<Result<Vec<_>>>()?;
    Ok(m.forecast(Tensor::cat(x, 0)))
}
// Build the requested trial entry independently of its archived snapshot/forecast.
fn registered_origin(key: &str) -> Result<Verified> {
    match key {
        "synthetic" => source::at(8, 120),
        "workspace" => source::workspace(),
        _ => Err("select synthetic or workspace".into()),
    }
}
fn replay_value(m: &Encoder, s: &Verified, d: &Device) -> Result<Value> {
    let predictions = [Mode::Full, Mode::WithoutEvents, Mode::WithoutRecall]
        .map(|mode| m.inspect(s, mode, d))
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"architecture":ARCH,"projection_sha256":m.projection_digest(),"schema_sha256":sha(PROFILE),"source":s.0.source,"source_sha256":s.0.source_digest,"sim_ms":s.0.sim_ms,"attention":attention(s),"predictions":predictions}),
    )
}
fn validation(m: &Encoder, d: &Device) -> Result<Value> {
    let rows = examples(&VALIDATION, Split::Validation)?;
    let mut totals = [0_f64; 3];
    let mut paired = [0_f64; 4];
    let mut counts = [0_usize; 2];
    let mut changed = [0_usize; 2];
    for batch in rows.chunks(BATCH) {
        let forecasts = [Mode::Full, Mode::WithoutEvents, Mode::WithoutRecall].map(|mode| {
            forecast_batch(m, batch, mode, d)
                .map(|t| t.into_data().try_to_vec::<f32>().expect("Flex f32"))
        });
        let [full, events, recall] = forecasts;
        let outputs = [full?, events?, recall?];
        for (i, row) in batch.iter().enumerate() {
            for (j, out) in outputs.iter().enumerate() {
                let abs = f64::from((out[i] - row.label).abs());
                totals[j] += abs;
                if row.current.is_some() {
                    paired[j] += abs;
                }
            }
            if let Some(current) = row.current {
                counts[1] += 1;
                paired[3] += f64::from((current - row.label).abs());
            }
            for j in 0..2 {
                changed[j] += usize::from(outputs[0][i] != outputs[j + 1][i]);
            }
            counts[0] += 1;
        }
    }
    Ok(
        json!({"histories":VALIDATION,"sampled":VALIDATION.len()*12,"observed_plus_10":counts[0],"complete_pairs":counts[1],"mae_modes":["full","without_events","without_recall"],"mae_observed":totals.map(|v|v/counts[0] as f64),"paired_modes":["full","without_events","without_recall","persistence"],"paired_mae":paired.map(|v|v/counts[1] as f64),"changed_from_full":changed}),
    )
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub config: Value,
    pub projection_sha256: String,
    pub model_file_sha256: String,
    pub weights_sha256: String,
    pub files: BTreeMap<String, String>,
}
fn io(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn write_json<T: Serialize>(p: &Path, v: &T) -> Result<()> {
    fs::write(p, serde_json::to_vec_pretty(v).map_err(io)?).map_err(io)
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&fs::read(path).map_err(io)?).map_err(io)
}
fn hashes(dir: &Path) -> Result<BTreeMap<String, String>> {
    FILES
        .into_iter()
        .map(|f| Ok((f.into(), sha(&fs::read(dir.join(f)).map_err(io)?))))
        .collect()
}
pub fn train(out: &Path) -> Result<Value> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = out.file_name().ok_or("missing output name")?;
    if out.exists() {
        return Err("bundle already exists".into());
    }
    let parent_dir = fs::File::open(parent).map_err(io)?;
    let staging = tempfile::Builder::new()
        .prefix(".cycle-encoder-")
        .tempdir_in(parent)
        .map_err(io)?;
    let path = staging.path();
    let d = Device::flex().autodiff();
    d.seed(713);
    let mut m = Encoder::new(&d);
    let initial = m.projection_digest();
    let mut opt = AdamWConfig::new().init();
    let rows = examples(&TRAIN, Split::Train)?;
    let mut norms = vec![];
    for _ in 0..EPOCHS {
        for batch in rows.chunks(BATCH) {
            let output = forecast_batch(&m, batch, Mode::Full, &d)?;
            let labels = tensor(batch.iter().map(|r| r.label).collect(), batch.len(), 1, &d);
            let grads = (output - labels).powf_scalar(2.).mean().backward();
            let gradient = m
                .projection
                .weight
                .val()
                .grad(&grads)
                .ok_or("lost event-projection gradient")?;
            norms.push(
                gradient
                    .into_data()
                    .try_to_vec::<f32>()
                    .map_err(io)?
                    .into_iter()
                    .map(|v| f64::from(v).powi(2))
                    .sum::<f64>()
                    .sqrt(),
            );
            let parameters = GradientsParams::from_grads(grads, &m);
            m = opt.step(LR, m, parameters);
        }
    }
    let projection = m.projection_digest();
    if initial == projection
        || !norms.iter().all(|n| n.is_finite())
        || norms.iter().all(|&n| n == 0.)
    {
        return Err("learned projection did not receive a finite update".into());
    }
    m.save_file(path.join("model.bpk")).map_err(io)?;
    let model_hash = sha(&fs::read(path.join("model.bpk")).map_err(io)?);
    let pure = Device::flex();
    let frozen = Encoder::new(&pure)
        .try_load_file(path.join("model.bpk"))
        .map_err(io)?;
    if frozen.projection_digest() != projection {
        return Err("saved projection mismatch".into());
    }
    fs::write(path.join("profile.json"), PROFILE).map_err(io)?;
    for key in ["synthetic", "workspace"] {
        let input = registered_origin(key)?;
        write_json(&path.join(format!("{key}.json")), input.snapshot())?;
        write_json(
            &path.join(format!("{key}-replay.json")),
            &replay_value(&frozen, &input, &pure)?,
        )?;
    }
    let study = json!({"config":config(),"train_observed":rows.len(),"projection_gradient_l2":norms,"initial_projection_sha256":initial,"final_projection_sha256":projection,"validation":validation(&frozen,&pure)?});
    write_json(&path.join("study.json"), &study)?;
    let manifest = Manifest {
        config: config(),
        projection_sha256: projection,
        model_file_sha256: model_hash,
        weights_sha256: frozen.weights_digest(),
        files: hashes(path)?,
    };
    write_json(&path.join("manifest.json"), &manifest)?;
    for f in FILES.into_iter().chain(["manifest.json"]) {
        fs::File::open(path.join(f))
            .and_then(|f| f.sync_all())
            .map_err(io)?;
    }
    fs::File::open(path)
        .and_then(|f| f.sync_all())
        .map_err(io)?;
    rustix::fs::renameat_with(
        &parent_dir,
        path.file_name().ok_or("staging name")?,
        &parent_dir,
        name,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(io)?;
    let _published = staging.keep();
    parent_dir.sync_all().map_err(io)?;
    Ok(study)
}
pub fn replay(dir: &Path, key: &str) -> Result<Value> {
    let expected = registered_origin(key)?;
    let (manifest, model) = load_frozen(dir)?;
    let d = Device::flex();
    let s: Snapshot = read_json(&dir.join(format!("{key}.json")))?;
    let checked = expected
        .verify_snapshot(&s)
        .map_err(|e| format!("registered {key} replay source mismatch: {e}"))?;
    let value = replay_value(&model, &checked, &d)?;
    let recorded: Value = read_json(&dir.join(format!("{key}-replay.json")))?;
    if recorded != value {
        return Err("frozen replay differs from recorded computation".into());
    }
    Ok(
        json!({"matched":true,"weights_sha256":manifest.weights_sha256,"model_file_sha256":manifest.model_file_sha256,"replay":value}),
    )
}

/// Load verified CPU inference parameters from the immutable research bundle.
pub fn load_frozen(dir: &Path) -> Result<(Manifest, Encoder)> {
    let manifest: Manifest = read_json(&dir.join("manifest.json"))?;
    if manifest.config != config()
        || manifest.files != hashes(dir)?
        || manifest.files.get("model.bpk") != Some(&manifest.model_file_sha256)
        || manifest.files["profile.json"] != sha(PROFILE)
    {
        return Err("artifact config or file hash mismatch".into());
    }
    let d = Device::flex();
    let model = Encoder::new(&d)
        .try_load_file(dir.join("model.bpk"))
        .map_err(io)?;
    if model.projection_digest() != manifest.projection_sha256
        || model.weights_digest() != manifest.weights_sha256
    {
        return Err("projection digest mismatch".into());
    }
    Ok((manifest, model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_entry_requires_its_registered_history_tick_clock_and_source_chain() {
        let expected = registered_origin("synthetic").unwrap();
        assert_eq!(expected.snapshot().sim_ms, 12000);
        assert_eq!(
            expected.snapshot().source_digest,
            "6ba8eae4d01add466e6809fc256a14e59545ed99569f86d5be0d3cc26161b7c8"
        );
        for (history, tick) in [(8, 121), (78, 120)] {
            let other = source::at(history, tick).unwrap();
            assert!(verify(other.snapshot()).is_ok());
            assert!(
                registered_origin("synthetic")
                    .unwrap()
                    .verify_snapshot(other.snapshot())
                    .is_err()
            );
        }
        let archive = registered_origin("workspace").unwrap();
        assert_eq!(archive.snapshot().source, SourceKey::WorkspaceReferenceR4);
        assert_eq!(archive.snapshot().source_digest, source::ARCHIVE_SHA);
        assert_eq!(archive.snapshot().sim_ms, 60000);
        assert!(archive.verify_snapshot(expected.snapshot()).is_err());
    }
}
