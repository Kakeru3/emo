//! T09k §5. Tester-owned, read-only oracle in the supervisor.
//! The only execution shared with the predictor is the upstream stream,
//! observation generator and tensor primitives. No Life, Forecast, training,
//! Head codec, archive loader or joined comparison supplies expected values.
use super::records::{
    Change, Fit, Manifest, Measure, Normal, Pin, Plan, Point, Pool, Prediction, Route, Row, State,
};
use crate::{
    Forward, Model, Profile, RecurrentPass, SavedForward, bounded, checkpoint,
    resident::parent_training::{
        Digests, Evidence, Probe, Receipts, Registration, Series, WindowEvidence,
    },
    values,
};
use burn::{module::Module, nn::LinearConfig, store::ModuleRecord, tensor::Device};
use burn_pack::{Bytes, DType, Reader, Scalar};
use cycle_encoder::{
    Content, SourceKey, Verified,
    model::{Encoder, Mode},
    source::CycleStream,
};
use emo_training_data::{Action, Kind, Observation, ObservedWorld, Promise, Spec, Split};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
};

type Result<T> = std::result::Result<T, String>;
type Body = [Option<u16>; 2];

const WIDTH: usize = 2064;
const EPSILON: f64 = 1e-6;
const CYCLE: &str = "ee6348d265e8c57a457a68f2521ad0a1fe5db0443b0a4a5d68e38e5b72a05740";
const A: Spec = Spec {
    kind: Kind::Short,
    history: 81,
    dataset_seed: 713,
    ticks: 1200,
};
const BODY: Spec = Spec { history: 61, ..A };
const ACTIONS: [Action; 2] = [Action::Eat, Action::Rest];

fn require(ok: bool, detail: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(format!("T09k oracle failed: {detail}"))
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn canonical<T: Serialize>(object: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(&serde_json::to_value(object).map_err(err)?).map_err(err)
}

fn read(file: &Path, mib: u64) -> Result<Vec<u8>> {
    let meta = file.symlink_metadata().map_err(err)?;
    require(
        meta.is_file() && meta.nlink() == 1 && (1..=(mib << 20)).contains(&meta.len()),
        "file or size",
    )?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(file)
        .map_err(err)?
        .take(meta.len() + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    require(bytes.len() as u64 == meta.len(), "file length changed")?;
    Ok(bytes)
}

fn document<T: DeserializeOwned + Serialize>(file: &Path) -> Result<T> {
    let bytes = read(file, 1)?;
    let parsed: T = serde_json::from_slice(&bytes).map_err(err)?;
    require(canonical(&parsed)? == bytes, "noncanonical document")?;
    Ok(parsed)
}

fn identical<T: Serialize>(file: &Path, object: &T) -> Result<String> {
    let bytes = read(file, 1)?;
    require(
        bytes == canonical(object)?,
        &format!("raw bytes at {}", file.display()),
    )?;
    Ok(sha(&bytes))
}

// Use exactly the caller's four successive receipts, keeping the verified chain
// distinct from the digests calculated inside A.
fn receipts(root: &Path, parent: &Registration) -> Result<Receipts> {
    let r = root.join("caller");
    let issued: Receipts = document(&r.join("seal.json"))?;
    require(
        issued.windows.len() == 2 && issued.seal.is_some(),
        "incomplete issued A",
    )?;
    for (i, file) in ["registration", "window-1", "window-2"].iter().enumerate() {
        let prefix = Receipts {
            registration: issued.registration.clone(),
            windows: issued.windows[..i].to_vec(),
            seal: None,
        };
        identical(&r.join(format!("{file}.json")), &prefix)?;
    }
    require(
        identical(&root.join("A/registration/registration.json"), parent)? == issued.registration,
        "A registration",
    )?;
    Ok(issued)
}

fn check_roles(root: &Path, plan: &Plan, direct: &Route, restored: &Route) -> Result<Receipts> {
    let hash = identical(&root.join("caller/plan.json"), plan)?;
    require(
        read(&root.join("caller/plan.sha256"), 1)? == hash.as_bytes(),
        "plan SHA",
    )?;
    let parent = &plan.parent;
    let registration = Registration::prospective(Series::A, &parent.run_id)?;
    require(
        parent == &registration
            && parent.spec == A
            && parent.family == 1
            && parent.split == Split::Train
            && parent.binding.profile
                == "sha256:5ce6117357236eb7824acdbec81ad5e681e157a7f176dab2a833906ffe64d902"
            && parent.sources.len() == 29
            && parent.binding.executable == sha(&fs::read("/proc/self/exe").map_err(err)?)
            && parent.binding.source_table == sha(&canonical(&parent.sources)?)
            && plan.format == "emo.c040.parent-delta.v1"
            && plan.spec == BODY
            && plan.family == 21
            && plan.split == Split::Train
            && plan.origins == [1, 20]
            && plan.update_tick == 30
            && plan.final_tick == 31
            && plan.supervisor == std::process::id()
            && plan.started_ns != 0
            && cycle_encoder::sha(cycle_encoder::PROFILE) == CYCLE,
        "plan, parent or executable",
    )?;
    for (spec, family) in [(A, 1), (BODY, 21)] {
        require(
            spec == Spec::standard(Kind::Short, spec.history, 713)
                && spec.history < 1000
                && spec.family() == family
                && spec.history % 40 == family
                && spec.split() == Split::Train,
            "unapproved generator",
        )?;
    }
    sources(plan)?;
    let issued = receipts(root, parent)?;
    let mut last = plan.started_ns;
    let mut pids = BTreeSet::from([plan.supervisor]);
    for (role, route) in [("direct", direct), ("restored", restored)] {
        let summary = &route.summary;
        identical(&root.join(role).join("summary.json"), summary)?;
        require(
            summary.role == role
                && summary.pid != 0
                && pids.insert(summary.pid)
                && summary.supervisor == plan.supervisor
                && summary.started_ns >= last
                && summary.ended_ns >= summary.started_ns
                && summary.executable == parent.binding.executable
                && summary.run_id == parent.run_id
                && summary.plan == hash
                && summary.receipts == issued
                && summary.normal.len() == 31
                && summary.fit.is_some() == (role == "direct")
                && route.h0.len() == 20
                && route.h1.len() == 21,
            "role, PID, time, provenance or cardinality",
        )?;
        last = summary.ended_ns;
    }
    Ok(issued)
}

// Independent checks on both original BurnPacks. The optimizer's 24 entries
// must be joined by the IDs in this specific window, never global IDs.
type Paths = BTreeMap<String, (Vec<usize>, String)>;

fn layout() -> BTreeMap<String, (Vec<usize>, bool)> {
    let mut all = BTreeMap::new();
    let mut layer = |path: &str, n, m, active| {
        all.insert(format!("{path}.weight"), (vec![n, m], active));
        all.insert(format!("{path}.bias"), (vec![m], active));
    };
    layer("encoder", 32, 128, true);
    for index in 0..2 {
        layer(&format!("pools.{index}"), 3584, 512, false);
    }
    for (index, width) in [512, 1024, 512].into_iter().enumerate() {
        layer(&format!("cross.{index}"), 2048 - width, 512, index == 0);
        for gate in ["update", "reset", "new"] {
            for (side, size) in [("hidden", width), ("input", 512)] {
                layer(
                    &format!("cells.{index}.{gate}_gate.{side}_transform"),
                    size,
                    width,
                    index == 0,
                );
            }
        }
    }
    layer("transition", 2054, 2048, true);
    for (name, outputs) in [("short", 18), ("long", 12), ("receipt", 1)] {
        layer(name, 2048, outputs, true);
    }
    all
}

fn tensor_hash(
    tensor: burn_pack::Tensor,
    shape: &[usize],
    variance: bool,
) -> Result<(String, bool)> {
    require(
        tensor.dtype == DType::F32 && tensor.shape.as_slice() == shape,
        "dtype or shape",
    )?;
    let values = tensor.into_bytes().map_err(err)?;
    require(
        values.len() == 4 * shape.iter().product::<usize>(),
        "payload length",
    )?;
    let mut nonzero = false;
    for word in values.as_chunks::<4>().0 {
        let x = f32::from_le_bytes(*word);
        if !x.is_finite() || variance && x < 0. {
            return Err("invalid model or moment value".into());
        }
        nonzero |= x != 0.;
    }
    Ok((sha(&values), nonzero))
}

fn digests(model: &Model, paths: &Paths) -> Result<Digests> {
    let projection = sha(&canonical(&(
        "linear32x128+tanh",
        &paths["encoder.weight"].1[7..],
        &paths["encoder.bias"].1[7..],
    ))?);
    require(
        projection == format!("sha256:{}", Encoder::linear_digest(&model.encoder)),
        "projection",
    )?;
    Ok(Digests {
        weights: format!("sha256:{}", checkpoint::weight_hash(model)),
        projection,
        per_path: sha(&canonical(paths)?),
    })
}

fn parameters(reader: Reader, layout_arg: Option<&Value>) -> Result<Paths> {
    require(
        reader.metadata().is_empty() && reader.scalars().is_empty(),
        "model metadata",
    )?;
    let mut paths = Paths::new();
    let mut expected = layout();
    let mut ids = BTreeSet::new();
    for tensor in reader.into_tensors().map_err(err)? {
        let name = tensor.name.clone();
        let (shape, active) = expected.remove(&name).ok_or("unexpected model tensor")?;
        let id = tensor.param_id.ok_or("missing model id")?;
        require(ids.insert(id), "duplicate model id")?;
        if let Some(list) = layout_arg {
            require(
                list[&name] == json!({"shape":shape,"id":id,"adam":active}),
                "model layout",
            )?;
        }
        paths.insert(name, (shape.clone(), tensor_hash(tensor, &shape, false)?.0));
    }
    require(
        paths.len() == 56 && expected.is_empty(),
        "missing model tensor",
    )?;
    Ok(paths)
}

fn optimizer(bytes: Vec<u8>, params: &Value, time: u64) -> Result<(String, [bool; 2])> {
    let reader = Reader::from_bytes(Bytes::from_bytes_vec(bytes)).map_err(err)?;
    let mut tensors = BTreeMap::new();
    let mut names = reader.metadata().clone();
    let mut fields = reader.scalars().clone();
    for tensor in reader.into_tensors().map_err(err)? {
        require(
            tensors.insert(tensor.name.clone(), tensor).is_none(),
            "duplicate optimizer entry",
        )?;
    }
    let mut moments = BTreeMap::new();
    let mut projection = [false; 2];
    for (name, (shape, active)) in layout() {
        if !active {
            continue;
        }
        let id = params[&name]["id"].as_u64().ok_or("optimizer ID")?;
        require(
            names.remove(&id.to_string()).as_ref() == Some(&name)
                && fields.remove(&format!("{id}.__rank")) == Some(Scalar::UInt(shape.len() as u64))
                && fields.remove(&format!("{id}.momentum.time")) == Some(Scalar::UInt(time)),
            "optimizer clock or owner",
        )?;
        let mut pair = [String::new(), String::new()];
        for (i, hash) in pair.iter_mut().enumerate() {
            let tensor = tensors
                .remove(&format!("{id}.momentum.moment_{}", i + 1))
                .ok_or("missing moment")?;
            require(tensor.param_id == Some(id), "moment id")?;
            let (digest, nonzero) = tensor_hash(tensor, &shape, i == 1)?;
            *hash = digest;
            if name == "encoder.weight" {
                projection[i] = nonzero;
            }
        }
        moments.insert(name, (shape, time, pair));
    }
    require(
        moments.len() == 24
            && tensors.is_empty()
            && names.is_empty()
            && fields.is_empty()
            && (time != 1 || projection == [true; 2]),
        "AdamW count or projection support",
    )?;
    Ok((sha(&canonical(&moments)?), projection))
}

fn sources(plan: &Plan) -> Result<()> {
    let mut expected = plan.parent.sources.clone();
    macro_rules! pin_inputs {
        ($($name:literal),+ $(,)?)=> {
            $(expected.insert($name.into(),sha(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"),"/../../",$name))));)+
        };
    }
    pin_inputs!(
        "crates/training-data/src/action_fork.rs",
        "crates/training-model/profiles/body-delta-v1.md",
        "crates/training-model/profiles/parent-delta-v1.md",
        "crates/training-model/profiles/parent-delta-v1.json",
        "crates/training-model/examples/verify-parent-delta/main.rs",
        "crates/training-model/src/resident/body_delta.rs",
        "crates/training-model/src/resident/body_delta/fit.rs",
        "crates/training-model/src/resident/body_delta/life.rs",
        "crates/training-model/src/resident/body_delta/parent.rs",
        "crates/training-model/src/resident/body_delta/save.rs",
        "crates/training-model/src/resident/body_delta/tests.rs",
        "crates/training-model/src/resident/body_delta/tests/fit_checks.rs",
        "crates/training-model/src/resident/body_delta/tests/forecast.rs",
        "crates/training-model/src/resident/body_delta/tests/integration.rs",
        "crates/training-model/src/resident/body_delta/tests/storage.rs",
        "crates/training-model/src/resident/parent_delta.rs",
        "crates/training-model/src/resident/parent_delta/archive.rs",
        "crates/training-model/src/resident/parent_delta/compare.rs",
        "crates/training-model/src/resident/parent_delta/contract.rs",
        "crates/training-model/src/resident/parent_delta/independent.rs",
        "crates/training-model/src/resident/parent_delta/negative.rs",
        "crates/training-model/src/resident/parent_delta/records.rs",
        "crates/training-model/src/resident/parent_delta/run.rs",
        "crates/training-model/src/resident/parent_delta/storage.rs",
        "crates/training-model/src/resident/parent_delta/tests.rs",
    );
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, hash) in &expected {
        require(
            sha(&fs::read(base.join(name)).map_err(err)?) == *hash,
            &format!("embedded source differs at {name}"),
        )?;
    }
    require(
        expected.len() == 54
            && plan.sources == expected
            && plan.sources_sha256 == sha(&canonical(&expected)?)
            && plan.parent.run_id == format!("A-{}-{}", plan.supervisor, plan.started_ns)
            && plan.profile_sha256
                == "sha256:0d0f0d22ae7902da45122c4ef1101bf5a394e39511602ae97805f75ae7cc8c31"
            && plan.profile_sha256
                == expected["crates/training-model/profiles/parent-delta-v1.json"]
            && plan.profile_sha256 == sha(plan.profile_text.as_bytes()),
        "effective sources or profile",
    )
}

fn counts(stream: &mut CycleStream, start: u64) -> Result<[usize; 6]> {
    let mut n = [0; 6];
    for local in 1..=200 {
        let (row, v) = stream.next().ok_or("missing parent row")??;
        let tick = start + local;
        require(
            row.tick == tick
                && row.sim_ms == tick * 100
                && row.sim_ms == v.snapshot().sim_ms
                && v.snapshot().source == (SourceKey::C040 { history: 81, tick })
                && row.mid_update == tick.is_multiple_of(10)
                && !row.slow_update,
            "parent time",
        )?;
        for (f, h) in row.future.iter().zip([10, 50, 300, 6000, 36000]) {
            require(
                f.offset_ticks == h && f.observed.is_some() == (tick + h <= 1200),
                "teacher timing",
            )?;
            if let Some(y) = &f.observed {
                n[0] += usize::from(y.nutrition.is_some()) + usize::from(y.fatigue.is_some());
                n[1] += usize::from(y.task_succeeded.is_some())
                    + usize::from(matches!(y.promise, Some(Promise::Kept | Promise::Missed)));
                n[2] += usize::from(y.goal_progress.is_some());
                n[3] += usize::from(y.partner_observed_response.is_some());
            }
        }
        let x = &row.input;
        n[4] += usize::from(x.receipt.is_some());
        if local > 10
            && (x.nutrition.is_some() || x.fatigue.is_some() || x.project_progress.is_some())
        {
            n[5] += 2048;
        }
    }
    require(n[0] > 0 && n[4] > 0 && n[5] > 0, "training support")?;
    Ok(n)
}

fn advance(model: &Model, forward: &mut Forward, v: &Verified) -> Result<()> {
    let device = &Device::flex();
    let x = Encoder::encode_with(&model.encoder, v, Mode::MaskCurrentReceipt, device)?.vector();
    require(
        x.dims() == [1, 512] && !x.is_autodiff() && values(x.clone()).iter().all(|v| v.is_finite()),
        "masked input",
    )?;
    forward.step_encoded(&RecurrentPass::inference(model, device), x);
    Ok(())
}

fn parent_output(
    model: &Model,
    f: &Forward,
    obs: &Observation,
    action: Action,
) -> Result<(Vec<f32>, [u32; 30])> {
    let d = &Device::flex();
    let joint = f.joint();
    let t = model.transition(joint.clone(), action, d);
    let pred = values(bounded::readout(
        model.predictions(joint, t.clone()),
        obs,
        d,
    ));
    let t = values(t);
    require(
        t.len() == 2048
            && t.iter().all(|x| x.is_finite())
            && pred.len() == 30
            && pred
                .iter()
                .enumerate()
                .all(|(i, v)| v.is_finite() && (i % 6 >= 3 || (0.0..=1.).contains(v))),
        "T or output",
    )?;
    Ok((t, std::array::from_fn(|i| pred[i].to_bits())))
}

fn probe(model: &Model) -> Result<Probe> {
    let mut stream = CycleStream::new(A)?;
    let mut f = Forward::new(Profile::Full, &Device::flex());
    for tick in 1..=10 {
        let (row, v) = stream.next().ok_or("missing probe cycle")??;
        require(tick == row.tick, "probe clock")?;
        advance(model, &mut f, &v)?;
        if tick == 10 {
            return Ok(Probe {
                tick,
                output_bits: parent_output(model, &f, &row.input, row.input.action)?.1,
                forward: sha(&serde_json::to_vec(&f.save()).map_err(err)?),
            });
        }
    }
    Err("missing probe".into())
}

fn payload(manifest: &Value, dir: &Path, i: usize) -> Result<Vec<u8>> {
    let (file, mib) = [
        ("model.bpk", 96),
        ("adam.bpk", 80),
        ("forward.json", 1),
        ("source.json", 1),
    ][i];
    let bytes = read(&dir.join(file), mib)?;
    require(
        manifest["payloads"][i] == json!({"name":file,"length":bytes.len(),"sha256":sha(&bytes)}),
        file,
    )?;
    Ok(bytes)
}

fn model_paths(model: &Model) -> Result<Paths> {
    let bytes = model.clone().into_record().into_bytes().map_err(err)?;
    parameters(Reader::from_bytes(bytes).map_err(err)?, None)
}

fn parent(
    root: &Path,
    plan: &Plan,
    issued: &Receipts,
    pid: u32,
) -> Result<(Model, Measure, Evidence)> {
    // No extra optimizer or training pass. Materialize in module visitation order
    // to check the fixed initial state and all 32 inactive paths.
    let d = &Device::flex().autodiff();
    d.seed(20261220);
    let seed = Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(d), d);
    let _ = checkpoint::weight_hash(&seed);
    let initial_paths = model_paths(&seed)?;
    let mut evidence = Evidence {
        initial: digests(&seed, &initial_paths)?,
        windows: vec![],
        probe: None,
    };
    let mut prior = evidence.initial.clone();
    let mut stream = CycleStream::new(A)?;
    let mut last = None;
    let mut previous = issued.registration.clone();
    let mut first_layout = None;
    let registration = &plan.parent;
    for number in 1usize..=2 {
        let dir = root.join(format!("A/window-{number}"));
        let m: Value = document(&dir.join("manifest.json"))?;
        let raw = sha(&canonical(&m)?);
        let end = number as u64 * 200;
        let groups = [end, end / 10, 0];
        let counts = counts(&mut stream, end - 200)?;
        let loss_bits =
            u32::try_from(m["loss_bits"].as_u64().ok_or("missing loss")?).map_err(err)?;
        let loss = f32::from_bits(loss_bits);
        let call = json!({"id":format!("{}-1",registration.run_id),"pid":pid,"start_boundary":0,"start_sha256":issued.registration});
        require(
            raw == issued.windows[number - 1]
                && m["format"] == "emo.c040.parent-window.v1"
                && m["run_id"] == registration.run_id
                && m["series"] == "A"
                && m["registration"] == issued.registration
                && m["parent"] == previous
                && m["binding"] == json!(registration.binding)
                && m["call"] == call
                && m["number"] == number
                && m["stage"] == 0
                && m["spec"] == json!(A)
                && m["start_tick"] == end - 200
                && m["end_tick"] == end
                && m["rows"] == 200
                && m["groups"] == json!(groups)
                && m["optimizer_step"].as_bool() == Some(true)
                && m["counts"] == json!(counts)
                && loss.is_finite()
                && loss >= 0.
                && m["initial"] == json!(evidence.initial)
                && m["layout"].as_object().is_some_and(|x| x.len() == 56)
                && m["payloads"].as_array().is_some_and(|x| x.len() == 4),
            "parent window, clock or identity",
        )?;
        previous = raw;
        if let Some(first) = &first_layout {
            require(first == &m["layout"], "parent IDs changed")?;
        } else {
            first_layout = Some(m["layout"].clone());
        }
        let cursor = payload(&m, &dir, 3)?;
        require(cursor == stream.snapshot()?, "parent source cursor")?;
        let forward = payload(&m, &dir, 2)?;
        let saved: SavedForward = serde_json::from_slice(&forward).map_err(err)?;
        require(
            saved.h[2].iter().all(|v| v.to_bits() == 0)
                && saved.pools[0].count == 0
                && saved.pools[1].count == end as usize,
            "parent group update",
        )?;
        let time = number as u64;
        let bytes = Bytes::from_bytes_vec(payload(&m, &dir, 0)?).shared();
        let paths = parameters(
            Reader::from_bytes(bytes.clone()).map_err(err)?,
            Some(&m["layout"]),
        )?;
        for (name, (_, active)) in layout() {
            require(
                active || initial_paths[&name] == paths[&name],
                "inactive weight changed",
            )?;
        }
        let (moments, projection_nonzero) = optimizer(payload(&m, &dir, 1)?, &m["layout"], time)?;
        let record = ModuleRecord::from_bytes(bytes).map_err(err)?;
        let model = seed.clone().try_load_record(record).map_err(err)?.valid();
        require(
            !model.encoder.weight.val().is_autodiff() && model_paths(&model)? == paths,
            "raw model vs loaded model",
        )?;
        let current = digests(&model, &paths)?;
        require(
            m["weights"] == current.weights
                && m["projection"] == current.projection
                && prior.weights != current.weights
                && prior.projection != current.projection,
            "parent unchanged or digest mismatch",
        )?;
        prior = current.clone();
        evidence.windows.push(WindowEvidence {
            current: current.clone(),
            rows: 200,
            end_tick: end,
            counts,
            loss_bits,
            optimizer_step: true,
            groups,
            model_paths: 56,
            moment_paths: 24,
            moment_time: time,
            moments,
            projection_nonzero,
            forward: sha(&forward),
            source: sha(&cursor),
        });
        eprintln!(
            "T09k oracle A window={number} counts={counts:?} groups={groups:?} paths={} AdamW=24 time={time} projection_support={projection_nonzero:?} weights={} projection={}",
            paths.len(),
            current.weights,
            current.projection
        );
        last = Some((
            model,
            Measure {
                digests: current,
                paths,
            },
        ));
    }
    let (model, measure) = last.ok_or("missing parent")?;
    let seal = json!({
        "format":"emo.c040.parent-seal.v1","purpose":"software_verification",
        "run_id":registration.run_id,"series":"A","registration":issued.registration,
        "windows":issued.windows,"current":measure.digests,"binding":registration.binding,
        "qualification":"NOT_QUALIFIED","live":false,"research":false,"evaluation":false,"experience_credit":0,
    });
    require(
        Some(identical(&root.join("A/seal/seal.json"), &seal)?) == issued.seal,
        "parent seal",
    )?;
    evidence.probe = Some(probe(&model)?);
    Ok((model, measure, evidence))
}

struct Saved {
    sha: String,
    // A row contains the adjacent w, m and v blocks in that order.
    rows: [Vec<f32>; 4],
}

fn decode(bytes: &[u8], weights: &str, generation: u8) -> Result<Saved> {
    let mut header = Vec::new();
    for part in [
        "resident-body-delta/v1",
        "NOT_QUALIFIED",
        "flex-f32/c030-mask-current-receipt/train713/single-pass-v1",
        "bias/body-permille-mask/age0-9-or-unknown/T-div-2048/v1",
        "one-request-plus-9/p0-p1-present-plus-delta/clip01/v1",
        "huber1-raw-global-N/adamw-row-lr1e-3-wd1e-2-b0.9-0.999-eps1e-8/v1",
        "f64-accumulate/f32-le-w-m-v/v1",
        CYCLE,
        weights.strip_prefix("sha256:").ok_or("parent digest")?,
    ] {
        header.extend_from_slice(part.as_bytes());
        header.push(0);
    }
    let stride = 14 + 12 * WIDTH;
    require(
        bytes.len() == header.len() + 4 * stride && bytes.starts_with(&header),
        "body header or length",
    )?;
    let mut rows = std::array::from_fn(|_| Vec::with_capacity(3 * WIDTH));
    let mut recoded = header.clone();
    for (i, tag) in [b"EN", b"EF", b"RN", b"RF"].into_iter().enumerate() {
        let offset = header.len() + i * stride;
        recoded.extend_from_slice(tag);
        recoded.extend_from_slice(&2064u32.to_le_bytes());
        recoded.extend_from_slice(&u64::from(generation).to_le_bytes());
        for (j, word) in bytes[offset + 14..offset + stride]
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
        {
            let x = f32::from_le_bytes(*word);
            if !x.is_finite() || j >= 2 * WIDTH && x < 0. || generation == 0 && x.to_bits() != 0 {
                return Err(format!("invalid H{generation} row={i} offset={j}"));
            }
            rows[i].push(x);
            recoded.extend_from_slice(&x.to_le_bytes());
        }
    }
    require(recoded == bytes, "head row, width, clock or bytes")?;
    Ok(Saved {
        sha: sha(bytes),
        rows,
    })
}

// Check the original external hashes first. Even a recomputed envelope must
// bind the same complete parent receipt chain.
fn provenance(pin: &Pin, m: &Manifest, bytes: &[u8], issued: &Receipts) -> Result<()> {
    require(
        pin.manifest == sha(&canonical(m)?)
            && pin.body == sha(bytes)
            && m.body == pin.body
            && m.length == bytes.len(),
        "head pin",
    )?;
    require(&m.receipts == issued, "head parent provenance")
}

fn saved(
    root: &Path,
    plan: &Plan,
    issued: &Receipts,
    measure: &Measure,
    direct: &Route,
    restored: &Route,
) -> Result<[Saved; 2]> {
    let mut previous = None;
    let mut results = Vec::new();
    for i in 0..2 {
        let dir = root.join(format!("h{i}"));
        let pin: Pin = document(&root.join(format!("caller/h{i}.json")))?;
        let m: Manifest = document(&dir.join("manifest.json"))?;
        let raw = read(&dir.join("head.bin"), 1)?;
        provenance(&pin, &m, &raw, issued)?;
        require(
            direct.summary.heads[i] == pin
                && restored.summary.heads[i] == pin
                && m.format == "emo.c040.parent-delta-head.v1"
                && m.purpose == "software_verification"
                && m.qualification == "NOT_QUALIFIED"
                && m.experience_credit == 0
                && !m.live
                && !m.research
                && !m.evaluation
                && m.run_id == plan.parent.run_id
                && m.plan == sha(&canonical(plan)?)
                && m.final_model == measure.digests
                && m.spec == BODY
                && m.origins == [1, 20]
                && m.generation == i as u8
                && m.previous == previous
                && m.fit.as_ref()
                    == if i == 0 {
                        None
                    } else {
                        direct.summary.fit.as_ref()
                    },
            "head binding or generation",
        )?;
        results.push(decode(&raw, &measure.digests.weights, i as u8)?);
        if i == 1 {
            let mut other = m.clone();
            other.receipts.registration = sha(b"independent different A registration");
            let altered = Pin {
                manifest: sha(&canonical(&other)?),
                body: pin.body.clone(),
            };
            let failure = provenance(&altered, &other, &raw, issued).err();
            require(
                altered.manifest != pin.manifest
                    && failure.as_deref() == Some("T09k oracle failed: head parent provenance"),
                "independent provenance negative",
            )?;
            eprintln!(
                "T09k oracle negative rehashed-H1-manifest={} body={} expected=head-parent-provenance actual={failure:?}",
                altered.manifest, altered.body
            );
        }
        eprintln!(
            "T09k oracle H{i} rows=EN,EF,RN,RF width={WIDTH} clock={i} recoded={} body={} manifest={}",
            raw.len(),
            pin.body,
            pin.manifest
        );
        previous = Some(pin.manifest);
    }
    results.try_into().map_err(|_| "head count".into())
}

fn fraction(x: u16) -> f32 {
    f32::from(x) / 1000.0
}

fn body(x: &Observation) -> Result<Body> {
    let now = [x.nutrition, x.fatigue];
    require(now.into_iter().flatten().all(|v| v <= 1000), "body range")?;
    Ok(now)
}

// Search for the most recent *observed adjacent* change, independently at
// each origin. An unavailable pair is never a bridge between observations.
fn age(history: &[Body]) -> Option<usize> {
    history.windows(2).rev().take(10).position(|pair| {
        (0..2).any(|axis| matches!((pair[0][axis],pair[1][axis]),(Some(a),Some(b)) if a!=b))
    })
}

fn features(history: &[Body], t: &[f32]) -> Result<Vec<f32>> {
    let mut phi = vec![1.0];
    for axis in history.last().ok_or("missing observation")? {
        phi.push(axis.map_or(0., fraction));
        phi.push(if axis.is_some() { 1. } else { 0. });
    }
    let index = age(history).unwrap_or(10);
    for bin in 0..=10 {
        phi.push(if bin == index { 1. } else { 0. });
    }
    phi.extend(t.iter().map(|z| z / 2048.0));
    require(
        phi.len() == WIDTH && phi.iter().all(|v| v.is_finite()),
        "feature width or value",
    )?;
    Ok(phi)
}

fn prediction(
    head: &Saved,
    branch: usize,
    now: Body,
    parent: [u32; 30],
    phi: &[f32],
) -> Result<Prediction> {
    let mut values = parent;
    let mut change = [None, None];
    for (axis, x) in now.into_iter().enumerate() {
        let Some(x) = x else { continue };
        let w = &head.rows[2 * branch + axis][..WIDTH];
        let mut offset = 0_f64;
        for (weight, feature) in w.iter().zip(phi) {
            offset += f64::from(*weight) * f64::from(*feature);
        }
        let raw = f64::from(fraction(x)) + offset;
        require(
            (raw as f32).is_finite() && (offset as f32).is_finite(),
            "nonfinite forecast",
        )?;
        let position = if raw < 0. {
            "Below"
        } else if raw == 0. {
            "Zero"
        } else if raw < 1. {
            "Inside"
        } else if raw == 1. {
            "One"
        } else {
            "Above"
        };
        values[axis] = (raw.clamp(0., 1.) as f32).to_bits();
        change[axis] = Some(Change {
            delta: (offset as f32).to_bits(),
            raw: (raw as f32).to_bits(),
            position: position.into(),
        });
    }
    Ok(Prediction {
        request: ACTIONS[branch],
        parent,
        values,
        change,
        features: bits(phi),
    })
}

fn bits(xs: &[f32]) -> Vec<u32> {
    xs.iter().map(|v| v.to_bits()).collect()
}

fn state(f: &Forward, tick: u64) -> Result<(State, String)> {
    let s = f.save();
    for (group, h) in s.h.iter().enumerate() {
        require(
            h.len() == [512, 1024, 512][group]
                && h.iter().all(|x| x.is_finite())
                && (group != 2 || h.iter().all(|x| x.to_bits() == 0)),
            "hidden states",
        )?;
    }
    for (i, p) in s.pools.iter().enumerate() {
        let period = [10, 600][i];
        let count = tick as usize % period;
        let end = if i == 0 {
            [3, 5, 8, 10]
        } else {
            [150, 300, 450, 600]
        };
        let mut start = 0;
        let counts = end.map(|limit| {
            let n = count.min(limit) - count.min(start);
            start = limit;
            n
        });
        require(
            p.width == 512
                && p.period == period
                && p.count == count
                && p.counts == counts
                && [&p.sum, &p.max, &p.last]
                    .into_iter()
                    .chain(p.quarter.iter())
                    .all(|row| row.len() == 512 && row.iter().all(|v| v.is_finite())),
            "pool position or contents",
        )?;
    }
    let hash = sha(&serde_json::to_vec(&s).map_err(err)?);
    Ok((
        State {
            stream: tick,
            world: tick,
            h: s.h.map(|v| bits(&v)),
            pools: s.pools.map(|p| Pool {
                width: p.width,
                period: p.period,
                count: p.count,
                sum: bits(&p.sum),
                max: bits(&p.max),
                last: bits(&p.last),
                quarter: p.quarter.map(|q| bits(&q)),
                counts: p.counts,
            }),
        },
        hash,
    ))
}

// Pool all scalar residuals from the independently observed endpoints. The
// same N normalizes every row, including endpoints with no change.
#[derive(Default)]
struct Batch {
    loss: f64,
    counts: [[usize; 3]; 4], // present at both endpoints, missing here, missing there
    zero: usize,
    gradients: [Vec<f64>; 4],
    points: Vec<String>,
}

fn f64_value(text: &str) -> Result<f64> {
    let bits = u64::from_str_radix(text, 16).map_err(err)?;
    let x = f64::from_bits(bits);
    require(
        x.is_finite() && x >= 0. && format!("{bits:016x}") == text,
        "loss record",
    )?;
    Ok(x)
}

impl Batch {
    fn observe(&mut self, request: usize, current: Body, endpoint: Body, phi: &[f32]) {
        for (axis, (x, y)) in current.into_iter().zip(endpoint).enumerate() {
            let index = 2 * request + axis;
            let counts = &mut self.counts[index];
            counts[1] += usize::from(x.is_none());
            counts[2] += usize::from(y.is_none());
            if let (Some(x), Some(y)) = (x, y) {
                counts[0] += 1;
                self.zero += usize::from(x == y);
                let residual = f64::from(fraction(x)) - f64::from(fraction(y));
                // Huber with delta=1 in its quadratic + excess form.
                let slope = residual.clamp(-1., 1.);
                self.loss += slope * (residual - 0.5 * slope);
                let grad = &mut self.gradients[index];
                grad.resize(WIDTH, 0.);
                for (sum, v) in grad.iter_mut().zip(phi) {
                    *sum += slope * f64::from(*v);
                }
            }
        }
    }

    fn verify(&self, fit: &Fit, h1: &Saved) -> Result<()> {
        let valid: usize = self.counts.iter().map(|c| c[0]).sum();
        require(
            self.points.len() == 20
                && fit.teacher == "issued.observe/t+1-request/t+2..10-policy"
                && fit.last_tick == 30
                && fit.points == self.points
                && fit.updated
                && fit.valid == valid
                && (1..=80).contains(&valid),
            "training points, clock or N",
        )?;
        let mean = self.loss / valid as f64;
        let sum_error = (f64_value(&fit.loss_sum)? - self.loss).abs();
        let mean_error = (f64_value(&fit.loss_mean)? - mean).abs();
        require(
            sum_error <= EPSILON && mean_error <= EPSILON,
            "Huber sum or mean",
        )?;
        let mut maxima = [0.0_f64; 3];
        let mut nonzero = 0;
        for (row, [valid_row, missing_current, missing_endpoint]) in
            self.counts.into_iter().enumerate()
        {
            let expected = Row {
                valid: valid_row,
                missing_current,
                missing_endpoint,
                updated: true,
                clock: 1,
            };
            require(
                valid_row > 0 && fit.rows[row] == expected && self.gradients[row].len() == WIDTH,
                "row missing, clock or denominator",
            )?;
            for (index, sum) in self.gradients[row].iter().enumerate() {
                let q = sum / valid as f64;
                let m = 0.1 * q;
                let v = 0.001 * q * q;
                let w = -0.001 * (m / (1. - 0.9)) / ((v / (1. - 0.999)).sqrt() + 1e-8);
                nonzero += usize::from(h1.rows[row][index] != 0.);
                for (slot, value) in [w, m, v].into_iter().enumerate() {
                    let actual = h1.rows[row][slot * WIDTH + index];
                    let diff = (f64::from(actual) - f64::from(value as f32)).abs();
                    if !diff.is_finite() || diff > EPSILON {
                        return Err(format!(
                            "AdamW mismatch row={row} slot={slot} offset={index} diff={diff}"
                        ));
                    }
                    maxima[slot] = maxima[slot].max(diff);
                }
            }
        }
        require(nonzero > 0, "no head change")?;
        eprintln!(
            "T09k oracle rows(valid,missing_here,missing_endpoint)={:?} N={valid} zero_changes={} loss_sum={} mean={mean} diff=[{sum_error},{mean_error}] w_m_v_checked=24768 max_abs={maxima:?} nonzero_w={nonzero} clocks=0->1",
            self.counts, self.zero, self.loss
        );
        Ok(())
    }
}

fn check_source(tick: u64, input: &Observation, source: &str, v: &Verified) -> Result<()> {
    let snapshot = v.snapshot();
    require(
        snapshot.source == (SourceKey::C040 { history: 61, tick })
            && snapshot.profile_sha256 == CYCLE
            && snapshot.sim_ms == 100 * tick
            && snapshot.source_digest == source
            && snapshot.slots.len() == 5,
        "normal source or clock",
    )?;
    let slot = &snapshot.slots[1];
    let Content::Body(values) = &slot.content else {
        return Err("missing verified body".into());
    };
    let expected_ref = cycle_encoder::digest(&(source, 1usize, &slot.content));
    let prediction = cycle_encoder::digest(&("prediction", &expected_ref));
    require(
        slot.id == 1
            && slot.pass == 1
            && slot.original_ms == 100 * tick
            && slot.source_ref == expected_ref
            && slot.prediction_use.as_ref() == Some(&prediction)
            && [values[0], values[7]].map(|x| x.map(f32::to_bits))
                == body(input)?.map(|x| x.map(|y| fraction(y).to_bits())),
        "unavailable body slot or permille mask",
    )
}

fn trace(world: &ObservedWorld, action: Action) -> Result<[Observation; 10]> {
    let mut branch = world.clone();
    let mut observations = Vec::new();
    for step in 1..=10 {
        let item = branch
            .advance((step == 1).then_some(action))
            .ok_or("missing branch observation")?;
        require(
            branch.tick() == world.tick() + step && (step != 1 || item.action == action),
            "branch action or time",
        )?;
        body(&item)?;
        observations.push(item);
    }
    observations.try_into().map_err(|_| "branch length".into())
}

struct Origin {
    normal: Normal,
    state: State,
    digest: String,
    current: Body,
    age: Option<usize>,
    features: [Vec<f32>; 2],
    outputs: [[u32; 30]; 2],
}

impl Origin {
    fn new(model: &Model, f: &Forward, normal: Normal, history: &[Body]) -> Result<Self> {
        let (state, digest) = state(f, normal.tick)?;
        let (eat, first) = parent_output(model, f, &normal.input, Action::Eat)?;
        let (rest, second) = parent_output(model, f, &normal.input, Action::Rest)?;
        Ok(Self {
            current: body(&normal.input)?,
            normal,
            state,
            digest,
            age: age(history),
            features: [features(history, &eat)?, features(history, &rest)?],
            outputs: [first, second],
        })
    }

    fn point(&self, head: &Saved, weights: &str) -> Result<Point> {
        let make = |branch: usize| {
            prediction(
                head,
                branch,
                self.current,
                self.outputs[branch],
                &self.features[branch],
            )
        };
        Ok(Point {
            before: self.state.clone(),
            after: self.state.clone(),
            spec: BODY,
            tick: self.normal.tick,
            sim_ms: self.normal.tick * 100,
            source_sha256: self.normal.source_sha256.clone(),
            forward_sha256: self.digest.clone(),
            parent_sha256: weights.into(),
            head_sha256: head.sha.clone(),
            observed_action: self.normal.input.action,
            current: self.current,
            change_age: self.age,
            predictions: [make(0)?, make(1)?],
            branches: None,
        })
    }
}

fn same(expected: &Point, actual: &Point) -> Result<()> {
    require(
        expected.before == actual.before && expected.after == actual.after,
        "hidden, pools or cursors",
    )?;
    require(expected.change_age == actual.change_age, "change age")?;
    for (want, got) in expected.predictions.iter().zip(&actual.predictions) {
        require(
            want.request == got.request && want.parent == got.parent,
            "request or parent output",
        )?;
        require(want.features == got.features, "features")?;
        require(
            want.values == got.values && want.change == got.change,
            "output, raw value, delta or position",
        )?;
    }
    require(expected.branches == actual.branches, "branch observations")?;
    require(expected == actual, "origin or binding")
}

fn both(
    root: &Path,
    direct: &Point,
    restored: &Point,
    mut expected: Point,
    generation: u8,
) -> Result<String> {
    let file = format!("h{generation}-{}.json", expected.tick);
    same(&expected, direct).map_err(|e| format!("direct {file}: {e}"))?;
    let digest = identical(&root.join("direct").join(&file), &expected)?;
    expected.branches = None;
    same(&expected, restored).map_err(|e| format!("restored {file}: {e}"))?;
    identical(&root.join("restored").join(&file), &expected)?;
    if generation == 0 && expected.tick == 20 {
        let mut changed = restored.clone();
        changed.predictions[0].features[16] ^= 1;
        let failure = same(&expected, &changed).err();
        require(
            failure.as_deref() == Some("T09k oracle failed: features"),
            "independent feature negative",
        )?;
        eprintln!(
            "T09k oracle negative restored {file} Eat feature[16]^1 expected=features actual={failure:?}"
        );
    }
    Ok(digest)
}

fn reconstruct(
    root: &Path,
    model: &Model,
    heads: &[Saved; 2],
    weights: &str,
    direct: &Route,
    restored: &Route,
) -> Result<()> {
    let mut stream = CycleStream::new(BODY)?;
    let mut world = ObservedWorld::new(BODY)?;
    let mut forward = Forward::new(Profile::Full, &Device::flex());
    let mut source = cycle_encoder::digest(&(emo_training_data::FORMAT, 61u32, 713u64, "short"));
    let mut history = Vec::new();
    let mut ages = Vec::new();
    let mut batch = Batch::default();
    let mut changed = 0;
    let mut observations = 0;
    let mut receipts = [0; 3];
    for tick in 1..=31 {
        let i = tick as usize - 1;
        let (mut input, v) = {
            let (row, v) = stream.next().ok_or("missing body cycle")??;
            let input = world.advance(None).ok_or("missing world cycle")?;
            require(
                row.input == input
                    && row.tick == tick
                    && row.sim_ms == tick * 100
                    && stream.consumed() == tick
                    && world.tick() == tick
                    && row.mid_update == tick.is_multiple_of(10)
                    && !row.slow_update,
                "normal cycle",
            )?;
            (input, v)
        };
        source = cycle_encoder::digest(&(&source, tick, tick * 100, &input));
        check_source(tick, &input, &source, &v)?;
        advance(model, &mut forward, &v)?;
        input.receipt = None;
        history.push(body(&input)?);
        let normal = Normal {
            input,
            tick,
            source_sha256: format!("sha256:{source}"),
        };
        require(
            direct.summary.normal[i] == normal && restored.summary.normal[i] == normal,
            "normal observation",
        )?;
        if tick == 30 {
            batch.verify(direct.summary.fit.as_ref().ok_or("missing fit")?, &heads[1])?;
        }
        if (21..=30).contains(&tick) {
            continue;
        }
        let origin = Origin::new(model, &forward, normal, &history)?;
        let h1 = origin.point(&heads[1], weights)?;
        let index = i.min(20);
        both(root, &direct.h1[index], &restored.h1[index], h1.clone(), 1)?;
        if tick == 31 {
            require(
                origin.state.pools[0].count == 1 && origin.state.pools[1].count == 31,
                "final pool positions",
            )?;
            continue;
        }
        ages.push(origin.age);
        let mut h0 = origin.point(&heads[0], weights)?;
        let traces = [trace(&world, Action::Eat)?, trace(&world, Action::Rest)?];
        for (request, trace) in traces.iter().enumerate() {
            for obs in trace {
                observations += 1;
                receipts[match obs.receipt {
                    Some(true) => 0,
                    Some(false) => 1,
                    None => 2,
                }] += 1;
            }
            batch.observe(
                request,
                origin.current,
                body(&trace[9])?,
                &origin.features[request],
            );
            for (axis, now) in origin.current.iter().enumerate() {
                if now.is_some()
                    && h0.predictions[request].values[axis] != h1.predictions[request].values[axis]
                {
                    changed += 1;
                }
            }
        }
        h0.branches = Some(traces);
        batch
            .points
            .push(both(root, &direct.h0[i], &restored.h0[i], h0, 0)?);
    }
    require(
        observations == 400 && changed > 0,
        "branch count or unchanged observed output",
    )?;
    eprintln!(
        "T09k oracle ordinary={} groups=31/3/0 age(t1..20)={ages:?} branches=40 observations={observations} receipts(yes,no,missing)={receipts:?} changed_known={changed}",
        history.len()
    );
    eprintln!(
        "T09k oracle bit equality both routes H0,H1 each t1..20 requests=40 parent=1200 preserved=1120 features=82560 T=81920 + H1 t31 requests=2 parent=60 preserved=56 features=4128 T=4096"
    );
    Ok(())
}

pub(super) fn verify(root: &Path, plan: &Plan, direct: &Route, restored: &Route) -> Result<()> {
    let issued = check_roles(root, plan, direct, restored)?;
    let (model, measure, evidence) = parent(root, plan, &issued, direct.summary.pid)?;
    for (route, n) in [(direct, 3), (restored, 2)] {
        let summary = &route.summary;
        require(
            summary.evidence == evidence
                && summary.measures.len() == n
                && summary.measures.iter().all(|x| x == &measure),
            "training evidence, probe or parent measurements",
        )?;
        eprintln!(
            "T09k oracle role={} pid={} supervisor={} measurements={n} paths={} probe=t10,30outputs",
            summary.role,
            summary.pid,
            summary.supervisor,
            measure.paths.len()
        );
    }
    let heads = saved(root, plan, &issued, &measure, direct, restored)?;
    reconstruct(
        root,
        &model,
        &heads,
        &measure.digests.weights,
        direct,
        restored,
    )?;
    require(
        digests(&model, &model_paths(&model)?)? == measure.digests,
        "parent changed during verification",
    )?;
    eprintln!(
        "T09k oracle complete run={} plan={} sources={} seal={:?} negatives=2 replay_learning=0",
        plan.parent.run_id, direct.summary.plan, plan.sources_sha256, issued.seal
    );
    Ok(())
}
