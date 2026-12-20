//! Independent checks on the two issued series. No optimizer or trainer is run here.
//! Only the negative controls call the new library's read and seal entry points.
use burn_pack::{Bytes, DType, Reader, Scalar, Tensor};
use cycle_encoder::source::CycleStream;
use emo_training_data::{Action, Kind, Promise, Spec, Split, Stream};
use emo_training_model::resident::parent_training::{Receipts, Registration, Series};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

type Result<T> = std::result::Result<T, String>;
type Files = BTreeMap<String, Vec<u8>>;

const DIRS: [&str; 4] = ["registration", "window-1", "window-2", "seal"];
const PAYLOADS: [&str; 4] = ["model.bpk", "adam.bpk", "forward.json", "source.json"];
const SPEC: Spec = Spec {
    kind: Kind::Short,
    history: 81,
    dataset_seed: 713,
    ticks: 1200,
};
const PROFILE: &[u8] = include_bytes!("../../profiles/parent-training-v1.json");

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn require(ok: bool, issue: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(format!("independent verification failed: {issue}"))
    }
}

fn sha(raw: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(raw))
}

fn fields_hash(document: &Value) -> Result<String> {
    Ok(sha(&serde_json::to_vec(document).map_err(err)?))
}

// Read only the expected names. Keep and compare the actual byte strings, including
// the tampered copy immediately before and after each rejected operation.
fn entries(path: &Path, names: &[&str]) -> Result<()> {
    require(
        path.symlink_metadata().map_err(err)?.is_dir(),
        "invalid directory",
    )?;
    let mut expected: BTreeSet<_> = names.iter().copied().collect();
    for entry in fs::read_dir(path).map_err(err)? {
        let name = entry.map_err(err)?.file_name();
        require(
            name.to_str().is_some_and(|n| expected.remove(n)),
            "unexpected entry",
        )?;
    }
    require(expected.is_empty(), "missing entry")
}

fn snapshot(root: &Path, sealed: bool) -> Result<Files> {
    let dirs = &DIRS[..if sealed { 4 } else { 3 }];
    entries(root, dirs)?;
    let mut files = Files::new();
    for &dir in dirs {
        let names: &[&str] = match dir {
            "registration" => &["registration.json"],
            "seal" => &["seal.json"],
            _ => &[
                "manifest.json",
                "model.bpk",
                "adam.bpk",
                "forward.json",
                "source.json",
            ],
        };
        entries(&root.join(dir), names)?;
        for &name in names {
            let relative = format!("{dir}/{name}");
            let path = root.join(&relative);
            let limit: u64 = match name {
                "model.bpk" => 96,
                "adam.bpk" => 80,
                _ => 1,
            } << 20;
            let meta = path.symlink_metadata().map_err(err)?;
            require(
                meta.is_file() && meta.nlink() == 1 && meta.len() <= limit,
                "invalid file or size",
            )?;
            let mut bytes = Vec::with_capacity(meta.len() as usize);
            File::open(path)
                .map_err(err)?
                .take(limit + 1)
                .read_to_end(&mut bytes)
                .map_err(err)?;
            require(bytes.len() as u64 == meta.len(), "changed length")?;
            files.insert(relative, bytes);
        }
    }
    Ok(files)
}

fn issued_json(raw: &[u8], expected: &str) -> Result<Value> {
    require(
        sha(raw) == expected,
        "raw bytes differ from external receipt",
    )?;
    let parsed: Value = serde_json::from_slice(raw).map_err(err)?;
    require(
        serde_json::to_vec(&parsed).map_err(err)? == raw,
        "noncanonical document",
    )?;
    Ok(parsed)
}

fn verify_sources(pin: &Registration) -> Result<()> {
    // The caller's pre-training table must name these actual inputs, including this file.
    macro_rules! bound {
        ($($name:literal),+ $(,)?) => {
            $(
                require(
                    pin.sources.get($name) == Some(&sha(include_bytes!(
                        concat!(env!("CARGO_MANIFEST_DIR"), "/../../", $name)
                    ))),
                    concat!("source mismatch at ", $name),
                )?;
            )+
        };
    }
    bound!(
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "crates/training-data/Cargo.toml",
        "crates/training-data/src/lib.rs",
        "crates/training-data/src/registered_v1.rs",
        "crates/cycle-encoder/Cargo.toml",
        "crates/cycle-encoder/src/lib.rs",
        "crates/cycle-encoder/src/model.rs",
        "crates/cycle-encoder/src/source.rs",
        "crates/cycle-encoder/profiles/cycle512-v1.json",
        "crates/training-model/Cargo.toml",
        "crates/training-model/src/lib.rs",
        "crates/training-model/src/resident.rs",
        "crates/training-model/src/training.rs",
        "crates/training-model/src/checkpoint.rs",
        "crates/training-model/src/bounded.rs",
        "crates/training-model/registered/bounded.rs",
        "crates/training-model/src/resident/parent_training.rs",
        "crates/training-model/src/resident/parent_training/archive.rs",
        "crates/training-model/src/resident/parent_training/learning.rs",
        "crates/training-model/src/resident/parent_training/packs.rs",
        "crates/training-model/src/resident/parent_training/protocol.rs",
        "crates/training-model/src/resident/parent_training/tests.rs",
        "crates/training-model/profiles/parent-training-v1.json",
        "crates/training-model/profiles/parent-training-v1.md",
        "crates/training-model/examples/verify-parent-training/main.rs",
        "crates/training-model/examples/verify-parent-training/negative.rs",
        "crates/training-model/examples/verify-parent-training/independent.rs",
    );
    let profile: Value = serde_json::from_slice(PROFILE).map_err(err)?;
    let b = &pin.binding;
    let environment = "linux-x86_64-le/rust-1.100.1/burn-0.22.1-flex-cpu-f32/rayon-1";
    let effective = fields_hash(&json!([
        sha(PROFILE),
        environment,
        20261220,
        SPEC,
        200,
        2,
        [512, 1024, 512],
        [1, 10, 600],
        [2.0, 60.0, 3600.0],
        0.001,
        [1.0, 1.0, 0.5, 0.5, 0.5, 0.25]
    ]))?;
    require(
        pin.profile_text.as_bytes() == PROFILE
            && b.profile == sha(PROFILE)
            && b.environment == environment
            && b.effective == effective
            && b.executable == sha(&fs::read("/proc/self/exe").map_err(err)?)
            && fields_hash(&json!(pin.sources))? == b.source_table
            && b.procedure == pin.sources["crates/training-model/profiles/parent-training-v1.md"]
            && b.input == fields_hash(&profile["input"])?
            && b.output == fields_hash(&profile["output"])?
            && profile["id"] == "emo.c040.parent-training.v1"
            && profile["model"]["model_seed"] == 20261220
            && profile["input"]["cycle_profile"] == sha(cycle_encoder::PROFILE)
            && profile["output"]["horizons_ticks"] == json!([10, 50, 300, 6000, 36000])
            && profile["training"]["weights"] == json!([1, 1, 0.5, 0.5, 0.5, 0.25]),
        "profile, source table or executable",
    )
}

fn registration(files: &Files, pin: &Registration, receipt: &Receipts) -> Result<()> {
    require(
        pin.format == "emo.c040.parent-registration.v1"
            && pin.purpose == "software_verification"
            && pin.qualification == "NOT_QUALIFIED"
            && !(pin.live || pin.research || pin.evaluation)
            && pin.experience_credit == 0
            && !pin.run_id.is_empty()
            && pin.spec == SPEC
            && pin.family == 1
            && pin.split == Split::Train
            && pin.start_tick == 0
            && pin.window_rows == 200
            && pin.windows == 2
            && receipt.windows.len() == 2
            && receipt.seal.is_some(),
        "registration or missing receipt",
    )?;
    let saved = issued_json(
        &files["registration/registration.json"],
        &receipt.registration,
    )?;
    require(
        saved == json!(pin),
        "registration differs from pre-training pin",
    )
}

struct Expected {
    counts: [usize; 6],
    cursor: Vec<u8>,
}

// Count observed scalars directly in training-data. Neither targets() nor the
// training update supplies the oracle. The second stream witnesses the saved cursor.
fn observations() -> Result<Vec<Expected>> {
    let mut rows = Stream::new(SPEC)?;
    let mut cycles = CycleStream::new(SPEC)?;
    let mut windows = Vec::new();
    for (w, replies) in [20, 19].into_iter().enumerate() {
        let mut counts = [0usize; 6];
        for local in 1..=200 {
            let row = rows.next().ok_or("missing independent observation")?;
            let (other, verified) = cycles.next().ok_or("missing cycle")??;
            let tick = (200 * w + local) as u64;
            require(
                row == other
                    && row.tick == tick
                    && row.sim_ms == 100 * tick
                    && verified.snapshot().sim_ms == row.sim_ms
                    && row.input.action == Action::Cooperate
                    && row.mid_update == tick.is_multiple_of(10)
                    && !row.slow_update,
                "clock or training input",
            )?;
            for (f, h) in row.future.iter().zip([10, 50, 300, 6000, 36000]) {
                require(
                    f.offset_ticks == h && f.observed.is_some() == (tick + h <= 1200),
                    "horizon or terminal mask",
                )?;
                let Some(y) = &f.observed else { continue };
                counts[0] += usize::from(y.nutrition.is_some()) + usize::from(y.fatigue.is_some());
                counts[1] += usize::from(y.task_succeeded.is_some())
                    + usize::from(matches!(y.promise, Some(Promise::Kept | Promise::Missed)));
                counts[2] += usize::from(y.goal_progress.is_some());
                counts[3] += usize::from(y.partner_observed_response.is_some());
                // Family 1 in Shared has an observable reply at tick 20 mod 32.
                require(
                    y.partner_observed_response.is_some() == ((tick + h) % 32 == 20),
                    "unexpected partner mask",
                )?;
            }
            let x = &row.input;
            counts[4] += usize::from(x.receipt.is_some());
            if local > 10
                && (x.nutrition.is_some() || x.fatigue.is_some() || x.project_progress.is_some())
            {
                counts[5] += 2048;
            }
        }
        require(
            counts[3] == replies && counts[4] > 0 && counts[5] > 0,
            "missing training support",
        )?;
        windows.push(Expected {
            counts,
            cursor: cycles.snapshot()?,
        });
    }
    Ok(windows)
}

struct Parameter {
    name: String,
    shape: Vec<usize>,
    active: bool,
}

// Burn's module visitation follows struct field order. Enumerate the shapes and
// the gradient graph before inspecting either the manifest or the optimizer.
fn architecture() -> Vec<Parameter> {
    let mut paths = Vec::new();
    let mut linear = |name: &str, input, output, active| {
        for (suffix, shape) in [("weight", vec![input, output]), ("bias", vec![output])] {
            paths.push(Parameter {
                name: format!("{name}.{suffix}"),
                shape,
                active,
            });
        }
    };
    linear("encoder", 32, 128, true);
    for i in 0..2 {
        linear(&format!("pools.{i}"), 3584, 512, false);
    }
    for (i, width) in [1536, 1024, 1536].into_iter().enumerate() {
        linear(&format!("cross.{i}"), width, 512, i == 0);
    }
    for (i, width) in [512, 1024, 512].into_iter().enumerate() {
        for gate in ["update", "reset", "new"] {
            for (side, input) in [("input", 512), ("hidden", width)] {
                linear(
                    &format!("cells.{i}.{gate}_gate.{side}_transform"),
                    input,
                    width,
                    i == 0,
                );
            }
        }
    }
    linear("transition", 2054, 2048, true);
    linear("short", 2048, 18, true);
    linear("long", 2048, 12, true);
    linear("receipt", 2048, 1, true);
    paths
}

fn tensors(pack: Reader, expected: usize) -> Result<BTreeMap<String, Tensor>> {
    let mut by_name = BTreeMap::new();
    for t in pack.into_tensors().map_err(err)? {
        require(
            by_name.insert(t.name.clone(), t).is_none(),
            "duplicate tensor",
        )?;
    }
    require(by_name.len() == expected, "tensor count")?;
    Ok(by_name)
}

fn data(tensor: Tensor, id: u64, shape: &[usize], second: bool) -> Result<(Bytes, bool)> {
    require(
        tensor.dtype == DType::F32
            && tensor.shape.as_slice() == shape
            && tensor.param_id == Some(id),
        "tensor dtype, dimensions or owner",
    )?;
    let bytes = tensor.into_bytes().map_err(err)?;
    require(
        bytes.len() == 4 * shape.iter().product::<usize>(),
        "tensor length",
    )?;
    let mut any = false;
    for word in bytes.as_chunks::<4>().0 {
        let x = f32::from_le_bytes(*word);
        if !x.is_finite() || (second && x < 0.) {
            return Err("invalid F32 or negative variance".into());
        }
        any |= x != 0.;
    }
    Ok((bytes, any))
}

type Weights = BTreeMap<String, (Vec<usize>, String)>;
type Moments = BTreeMap<String, [String; 2]>;

#[derive(PartialEq)]
struct State {
    weights: Weights,
    moments: Moments,
    digests: Value,
}

fn state(model: &[u8], adam: &[u8], manifest: &Value, time: u64) -> Result<State> {
    let reader = |raw: &[u8]| Reader::from_bytes(Bytes::from_bytes_vec(raw.to_vec())).map_err(err);
    let model = reader(model)?;
    let adam = reader(adam)?;
    require(
        model.metadata().is_empty() && model.scalars().is_empty(),
        "unexpected model metadata",
    )?;
    let mut names = adam.metadata().clone();
    let mut scalars = adam.scalars().clone();
    let mut parameters = tensors(model, 56)?;
    let mut slots = tensors(adam, 48)?;
    let mut ids = BTreeSet::new();
    let mut weights = Weights::new();
    let mut moments = Moments::new();
    let mut whole = Sha256::new();
    let mut projection_support = [false; 2];
    let layout = manifest["layout"]
        .as_object()
        .ok_or("missing model layout")?;
    require(
        layout.len() == 56 && names.len() == 24 && scalars.len() == 48,
        "layout or optimizer metadata count",
    )?;

    for Parameter {
        name,
        shape,
        active,
    } in architecture()
    {
        let param = parameters
            .remove(&name)
            .ok_or_else(|| format!("missing parameter {name}"))?;
        let id = param.param_id.ok_or("missing parameter ID")?;
        require(
            ids.insert(id)
                && layout.get(&name) == Some(&json!({"id":id,"shape":shape,"adam":active})),
            &format!("incorrect model identity or layout at {name}"),
        )?;
        let (bytes, _) = data(param, id, &shape, false)?;
        for &dim in &shape {
            whole.update((dim as u64).to_le_bytes());
        }
        whole.update(&bytes[..]);
        weights.insert(name.clone(), (shape.clone(), sha(&bytes)));
        if !active {
            continue;
        }
        require(
            names.remove(&id.to_string()).as_deref() == Some(name.as_str())
                && scalars.remove(&format!("{id}.__rank"))
                    == Some(Scalar::UInt(shape.len() as u64))
                && scalars.remove(&format!("{id}.momentum.time")) == Some(Scalar::UInt(time)),
            &format!("wrong AdamW owner, rank or clock at {name}"),
        )?;
        let mut pair = [String::new(), String::new()];
        for (slot, hash) in pair.iter_mut().enumerate() {
            let key = format!("{id}.momentum.moment_{}", slot + 1);
            let tensor = slots
                .remove(&key)
                .ok_or_else(|| format!("missing {key} at {name}"))?;
            let (raw, nonzero) = data(tensor, id, &shape, slot == 1)?;
            *hash = sha(&raw);
            if name == "encoder.weight" {
                projection_support[slot] = nonzero;
            }
        }
        moments.insert(name, pair);
    }
    require(
        parameters.is_empty()
            && slots.is_empty()
            && names.is_empty()
            && scalars.is_empty()
            && weights.len() == 56
            && moments.len() == 24,
        "unmatched parameters or optimizer state",
    )?;
    require(
        time != 1 || projection_support == [true, true],
        "no first-step projection gradient",
    )?;

    // Encoder::linear_digest uses plain hex for the two inner hashes.
    let projection = fields_hash(&json!([
        "linear32x128+tanh",
        &weights["encoder.weight"].1[7..],
        &weights["encoder.bias"].1[7..]
    ]))?;
    let combined = format!("sha256:{:x}", whole.finalize());
    require(
        manifest["weights"] == combined && manifest["projection"] == projection,
        "invalid model or projection digest",
    )?;
    let digests = json!({"weights":combined,"projection":projection,"per_path":fields_hash(&json!(weights))?});
    eprintln!(
        "independent series={} window={time} model={} active={} times={time} pairs={} encoder.weight_nonzero={projection_support:?} moments={} weights={combined}",
        manifest["series"],
        weights.len(),
        moments.len(),
        moments.len(),
        fields_hash(&json!(moments))?
    );
    Ok(State {
        weights,
        moments,
        digests,
    })
}

fn finite_vector(v: &Value, width: usize, zero: bool) -> bool {
    v.as_array().is_some_and(|values| {
        values.len() == width
            && values.iter().all(|x| {
                x.as_f64()
                    .is_some_and(|n| (n as f32).is_finite() && (!zero || n == 0.))
            })
    })
}

fn forward(raw: &[u8], first: bool) -> Result<Value> {
    let value: Value = serde_json::from_slice(raw).map_err(err)?;
    let h = value["h"].as_array().ok_or("missing h")?;
    let pools = value["pools"].as_array().ok_or("missing pools")?;
    require(
        h.len() == 3
            && pools.len() == 2
            && finite_vector(&h[0], 512, false)
            && finite_vector(&h[1], 1024, false)
            && finite_vector(&h[2], 512, true),
        "hidden states or unadvanced slow group",
    )?;
    let slow: [usize; 4] = if first {
        [150, 50, 0, 0]
    } else {
        [150, 150, 100, 0]
    };
    for (pool, period, bins) in [(&pools[0], 10, [0; 4]), (&pools[1], 600, slow)] {
        let count = bins.iter().sum::<usize>();
        require(
            pool["width"] == 512
                && pool["period"] == period
                && pool["count"] == count
                && pool["counts"] == json!(bins)
                && ["sum", "max", "last"]
                    .iter()
                    .all(|&k| finite_vector(&pool[k], 512, count == 0)),
            "pool state",
        )?;
        let chunks = pool["quarter"].as_array().ok_or("missing pool quarters")?;
        require(
            chunks.len() == 4
                && chunks
                    .iter()
                    .zip(bins)
                    .all(|(v, n)| finite_vector(v, 512, n == 0)),
            "pool quarter support",
        )?;
    }
    Ok(pools[1]["quarter"][0].clone())
}

struct Window {
    manifest: Value,
    state: State,
    first_quarter: Value,
}

fn inspect_window(
    files: &Files,
    pin: &Registration,
    issued: &Receipts,
    index: usize,
    expected: &Expected,
) -> Result<Window> {
    let number = index + 1;
    let dir = DIRS[number];
    let read = |name: &str| files[&format!("{dir}/{name}")].as_slice();
    let m = issued_json(read("manifest.json"), &issued.windows[index])?;
    let parent = if index == 0 {
        &issued.registration
    } else {
        &issued.windows[0]
    };
    let resume = pin.series == Series::B && index == 1;
    let start = usize::from(resume);
    let call = &m["call"];
    require(
        m["format"] == "emo.c040.parent-window.v1"
            && m["run_id"] == pin.run_id
            && m["series"] == json!(pin.series)
            && m["binding"] == json!(pin.binding)
            && m["registration"] == issued.registration
            && m["parent"] == json!(parent)
            && call["start_boundary"] == start
            && call["start_sha256"] == json!(if resume { parent } else { &issued.registration })
            && call["id"] == format!("{}-{}", pin.run_id, start + 1)
            && call["pid"]
                .as_u64()
                .is_some_and(|n| n > 0 && n <= u64::from(u32::MAX)),
        "window identity, predecessor or invocation",
    )?;
    let loss_bits = u32::try_from(m["loss_bits"].as_u64().ok_or("missing loss")?).map_err(err)?;
    let loss = f32::from_bits(loss_bits);
    require(
        m["stage"] == 0
            && m["spec"] == json!(SPEC)
            && m["number"] == number
            && m["start_tick"] == 200 * index
            && m["end_tick"] == 200 * number
            && m["rows"] == 200
            && m["groups"] == json!([200 * number, 20 * number, 0])
            && m["optimizer_step"].as_bool() == Some(true)
            && m["counts"] == json!(expected.counts)
            && loss.is_finite()
            && loss >= 0.,
        "schedule, loss or teacher counts",
    )?;

    let payloads = m["payloads"].as_array().ok_or("payload table")?;
    require(payloads.len() == 4, "payload count")?;
    for (entry, name) in payloads.iter().zip(PAYLOADS) {
        let bytes = read(name);
        require(
            *entry == json!({"name":name,"length":bytes.len(),"sha256":sha(bytes)}),
            &format!("payload changed at {dir}/{name}"),
        )?;
    }
    require(
        read("source.json") == expected.cursor.as_slice(),
        "cursor differs from independent replay",
    )?;
    let first_quarter = forward(read("forward.json"), index == 0)?;
    let state = state(read("model.bpk"), read("adam.bpk"), &m, number as u64)?;
    eprintln!(
        "independent series={:?} window={number} manifest={} counts={:?} loss_bits={loss_bits} forward={} cursor={}",
        pin.series,
        issued.windows[index],
        expected.counts,
        sha(read("forward.json")),
        sha(&expected.cursor)
    );
    Ok(Window {
        manifest: m,
        state,
        first_quarter,
    })
}

fn series(
    files: &Files,
    pin: &Registration,
    issued: &Receipts,
    expected: &[Expected],
) -> Result<[Window; 2]> {
    let first = inspect_window(files, pin, issued, 0, &expected[0])?;
    let second = inspect_window(files, pin, issued, 1, &expected[1])?;
    let x = &first.manifest;
    let y = &second.manifest;
    require(
        (x["call"]["pid"] == y["call"]["pid"]) == (pin.series == Series::A)
            && x["layout"] == y["layout"]
            && first.first_quarter == second.first_quarter,
        "process, parameter identity or pool carry-over",
    )?;
    require(
        x["initial"] == y["initial"]
            && ["weights", "projection"].iter().all(|&key| {
                x["initial"][key].is_string() && x["initial"][key] != x[key] && x[key] != y[key]
            }),
        "initialization or missing update",
    )?;
    for p in architecture().into_iter().filter(|p| !p.active) {
        require(
            first.state.weights[&p.name] == second.state.weights[&p.name],
            &format!("inactive parameter changed at {}", p.name),
        )?;
    }
    let seal_hash = issued.seal.as_deref().ok_or("no seal receipt")?;
    let seal = issued_json(&files["seal/seal.json"], seal_hash)?;
    require(
        seal == json!({
            "format":"emo.c040.parent-seal.v1", "purpose":"software_verification",
            "run_id":pin.run_id,"series":pin.series,"registration":issued.registration,
            "windows":issued.windows,"current":second.state.digests,"binding":pin.binding,
            "qualification":"NOT_QUALIFIED","live":false,"research":false,"evaluation":false,
            "experience_credit":0
        }),
        "seal differs from externally specified run",
    )?;
    eprintln!(
        "independent series={:?} registration={} seal={} initial={}",
        pin.series, issued.registration, seal_hash, x["initial"]
    );
    Ok([first, second])
}

// Deliberately alter one pair of counts while preserving total support. Use the
// published receipt first, then authenticate the altered prefix for the structural test.
fn negative(
    original: &Files,
    pin: &Registration,
    issued: &Receipts,
    scratch: &Path,
    counts: [usize; 6],
    originals_unchanged: impl Fn() -> Result<()>,
) -> Result<()> {
    fs::create_dir(scratch).map_err(err)?;
    for name in DIRS {
        fs::create_dir(scratch.join(name)).map_err(err)?;
    }
    for (name, bytes) in original {
        File::create_new(scratch.join(name))
            .map_err(err)?
            .write_all(bytes)
            .map_err(err)?;
    }
    let mut copy = snapshot(scratch, true)?;
    require(&copy == original, "not a full independent copy")?;
    let target = "window-2/manifest.json";
    let mut changed = issued_json(&copy[target], &issued.windows[1])?;
    let mut wrong = counts;
    wrong[0] += 1;
    wrong[3] -= 1;
    changed["counts"] = json!(wrong);
    let raw = serde_json::to_vec(&changed).map_err(err)?;
    let updated = sha(&raw);
    require(updated != issued.windows[1], "mutation missing")?;
    fs::write(scratch.join(target), &raw).map_err(err)?;
    copy.insert(target.into(), raw);

    let failure = pin.read(scratch, issued).err();
    originals_unchanged()?;
    require(snapshot(scratch, true)? == copy, "read changed sealed copy")?;
    require(
        failure.as_deref() == Some("raw digest mismatch: manifest.json"),
        &format!("external receipt rejection was {failure:?}"),
    )?;
    eprintln!(
        "independent read rejected={failure:?} retained={} changed={updated} unchanged_files={}",
        issued.windows[1],
        copy.len()
    );

    fs::remove_file(scratch.join("seal/seal.json")).map_err(err)?;
    fs::remove_dir(scratch.join("seal")).map_err(err)?;
    copy.remove("seal/seal.json");
    let mut forged = issued.clone();
    forged.seal = None;
    forged.windows[1] = updated;
    let failure = pin.seal(scratch, &forged).err();
    originals_unchanged()?;
    require(
        snapshot(scratch, false)? == copy,
        "seal changed unsealed copy",
    )?;
    require(
        failure.as_deref() == Some("observation denominator mismatch"),
        &format!("relinked denominator rejection was {failure:?}"),
    )?;
    eprintln!(
        "independent seal rejected={failure:?} counts={counts:?} changed={wrong:?} relinked={} unchanged_files={} publications=0",
        forged.windows[1],
        copy.len()
    );

    // Only a fully checked, successful control is disposable. Preserve failed inputs.
    for name in copy.keys() {
        fs::remove_file(scratch.join(name)).map_err(err)?;
    }
    for name in &DIRS[..3] {
        fs::remove_dir(scratch.join(name)).map_err(err)?;
    }
    fs::remove_dir(scratch).map_err(err)
}

pub(super) fn verify(
    a: &Path,
    b: &Path,
    a_pin: &Registration,
    b_pin: &Registration,
    a_receipts: &Receipts,
    b_receipts: &Receipts,
    scratch: &Path,
) -> Result<()> {
    require(
        a_pin.series == Series::A
            && b_pin.series == Series::B
            && a_pin.run_id != b_pin.run_id
            && a_pin.binding == b_pin.binding
            && a_pin.sources == b_pin.sources
            && a_pin.profile_text == b_pin.profile_text
            && a_receipts.registration != b_receipts.registration,
        "designation or execution environment",
    )?;
    verify_sources(a_pin)?;
    let left = snapshot(a, true)?;
    let right = snapshot(b, true)?;
    registration(&left, a_pin, a_receipts)?;
    registration(&right, b_pin, b_receipts)?;
    let expected = observations()?;
    let continuous = series(&left, a_pin, a_receipts, &expected)?;
    let resumed = series(&right, b_pin, b_receipts, &expected)?;
    for (x, y) in continuous.iter().zip(&resumed) {
        require(
            x.manifest["call"]["pid"] != y.manifest["call"]["pid"]
                && x.state == y.state
                && x.manifest["initial"] == y.manifest["initial"]
                && x.manifest["loss_bits"] == y.manifest["loss_bits"]
                && x.manifest["payloads"][2] == y.manifest["payloads"][2],
            "independent A/B comparison",
        )?;
    }
    let parent = scratch
        .parent()
        .ok_or("no scratch parent")?
        .canonicalize()
        .map_err(err)?;
    require(
        !parent.starts_with(a.canonicalize().map_err(err)?)
            && !parent.starts_with(b.canonicalize().map_err(err)?),
        "copy inside original",
    )?;
    negative(
        &left,
        a_pin,
        a_receipts,
        scratch,
        expected[1].counts,
        || {
            require(
                snapshot(a, true)? == left && snapshot(b, true)? == right,
                "originals changed",
            )
        },
    )?;
    eprintln!(
        "independent A/B matched boundaries=4 counts=6 model_paths=56 adam_paths=24 unchanged_originals=2"
    );
    Ok(())
}
