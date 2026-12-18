//! The offline control exercises the audit with tiny BurnPacks. After training,
//! independently inspect both archives and require the admitted CLI to restore
//! and compare the exact same fourteen pairs, including non-terminal prefixes.
use burn_pack::{Bytes, DType, Reader, Scalar, Tensor, Writer};
use cycle_encoder::{digest, sha};
use emo_training_model::{
    campaign::{PLAN_HASH, Plan},
    training::Update,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

const ENDS: [usize; 14] = [1, 2, 8, 16, 24, 32, 40, 48, 56, 64, 68, 72, 73, 74];
const INITIAL: &str = "40db46f14fb84fb481ce4007dbd7875011042bdb9682fd42bbe2457916fccc3b";
const ORIGINAL_END: &str = "169b487e6608b97fd4c519342ef580456d70fba93f0f73523773e508e0bdf929";
const JSON_LIMIT: u64 = 1 << 20;
const PACK_LIMIT: u64 = 128 << 20;

fn read(path: &Path, limit: u64) -> Vec<u8> {
    let meta = path.symlink_metadata().unwrap();
    assert!(meta.is_file() && meta.len() <= limit, "{}", path.display());
    let mut data = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data.len() as u64, meta.len());
    data
}

// Every registered window has prediction, receipt and latent support. On this
// schedule each parameter in the group has advanced once per window since reset.
fn stage(end: usize) -> (usize, u64) {
    let (group, start) = match end {
        1..=64 => (0, 0),
        65..=72 => (1, 64),
        73..=74 => (2, 72),
        _ => panic!("unregistered end"),
    };
    (group, (end - start) as u64)
}

// Enumerate the expected paths from the architecture, independently of any
// names, IDs or counts advertised by the optimizer.
fn active(group: usize) -> BTreeSet<String> {
    let mut layers = ["short", "long", "receipt", "transition"]
        .map(String::from)
        .to_vec();
    layers.push(format!("cross.{group}"));
    if group > 0 {
        layers.push(format!("pools.{}", group - 1));
    }
    for gate in ["new", "reset", "update"] {
        for side in ["input", "hidden"] {
            layers.push(format!("cells.{group}.{gate}_gate.{side}_transform"));
        }
    }
    layers
        .into_iter()
        .flat_map(|p| [format!("{p}.weight"), format!("{p}.bias")])
        .collect()
}

type Layout = BTreeMap<String, (u64, Vec<usize>)>;
type Moments = BTreeMap<String, (Vec<usize>, u64, [String; 2])>;

fn moments(pack: Reader, layout: &Layout, end: usize) -> Moments {
    let (group, time) = stage(end);
    let expected = active(group);
    assert_eq!(pack.metadata().len(), expected.len());
    assert_eq!(pack.scalars().len(), 2 * expected.len());
    let mut names = BTreeMap::new();
    for path in expected {
        let (id, dims) = &layout[&path];
        assert_eq!(pack.metadata()[&id.to_string()], path);
        assert_eq!(
            pack.scalars()[&format!("{id}.__rank")],
            Scalar::UInt(dims.len() as u64)
        );
        assert_eq!(
            pack.scalars()[&format!("{id}.momentum.time")],
            Scalar::UInt(time)
        );
        for n in 1..=2 {
            let key = format!("{id}.momentum.moment_{n}");
            assert!(names.insert(key, (path.clone(), n)).is_none());
        }
    }
    let mut map = Moments::new();
    for t in pack.into_tensors().unwrap() {
        let (path, n) = names.remove(&t.name).unwrap();
        let (id, dims) = &layout[&path];
        assert_eq!(t.param_id, Some(*id));
        assert_eq!(t.dtype, DType::F32);
        assert_eq!(&t.shape.to_vec(), dims);
        let raw = t.into_bytes().unwrap();
        assert!(
            raw.as_chunks::<4>().0.iter().all(|bytes| {
                let x = f32::from_le_bytes(*bytes);
                x.is_finite() && (n == 1 || x >= 0.)
            }),
            "{end}: invalid moment {n} for {path}"
        );
        let row = map
            .entry(path)
            .or_insert_with(|| (dims.clone(), time, Default::default()));
        row.2[n - 1] = sha(&raw);
    }
    assert!(names.is_empty());
    assert_eq!(map.len(), if group == 0 { 22 } else { 24 });
    map
}

struct Archive<'a> {
    root: &'a Path,
    parent: String,
    layout: Layout,
}

impl<'a> Archive<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            parent: INITIAL.into(),
            layout: Layout::new(),
        }
    }

    fn inspect(&mut self, end: usize) -> (Value, Moments, BTreeMap<String, String>) {
        let dir = self.root.join(format!("chunk-{end:03}"));
        let raw = read(&dir.join("manifest.json"), JSON_LIMIT);
        let mut manifest: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(manifest["registration_sha256"], PLAN_HASH);
        assert_eq!(manifest["parent_manifest_sha256"], self.parent);
        assert_eq!(manifest["completed"], end);
        assert_eq!(manifest["stage"], stage(end).0);
        self.parent = sha(&raw);

        // Compare the trainer's f32 losses, allowing the historical JSON
        // writer's shorter representation of the same values.
        let updates: Vec<Update> = serde_json::from_value(manifest["updates"].take()).unwrap();
        assert_eq!(updates.len(), end);
        for u in &updates {
            assert!(u.optimizer_step && u.counts[..4].iter().any(|&n| n > 0));
            assert!(u.counts[4] > 0 && u.counts[5] > 0);
        }
        manifest["updates"] = json!(updates);

        let payload = |i: usize, file: &str, limit| {
            let data = read(&dir.join(file), limit);
            assert_eq!(sha(&data), manifest["payload_sha256"][i], "{end}: {file}");
            data
        };
        assert_eq!(manifest["payload_sha256"].as_array().unwrap().len(), 5);
        payload(2, "forward.json", JSON_LIMIT);
        payload(3, "source.json", JSON_LIMIT);
        assert_eq!(sha(&payload(4, "registration.json", JSON_LIMIT)), PLAN_HASH);
        let pack = |i, file| {
            Reader::from_bytes(Bytes::from_bytes_vec(payload(i, file, PACK_LIMIT))).unwrap()
        };
        let mut ids = BTreeSet::new();
        let mut layout = Layout::new();
        let mut weights = BTreeMap::new();
        for t in pack(0, "model.bpk").into_tensors().unwrap() {
            let (name, dtype, shape, id, bytes) = t.into_parts().unwrap();
            assert_eq!(dtype, DType::F32);
            let id = id.unwrap();
            assert!(ids.insert(id));
            assert!(layout.insert(name.clone(), (id, shape.to_vec())).is_none());
            weights.insert(name, sha(&bytes));
        }
        assert_eq!(layout.len(), 56);
        if self.layout.is_empty() {
            self.layout = layout;
        } else {
            assert_eq!(layout, self.layout, "unstable model identity at {end}");
        }
        let state = moments(pack(1, "adam.bpk"), &self.layout, end);
        (manifest, state, weights)
    }
}

fn audit(run: &Path, reference: &Path, operator: &Path, root: &Path) {
    let binary = Path::new(env!("CARGO_BIN_EXE_training-campaign"))
        .canonicalize()
        .unwrap();
    assert_eq!(operator.canonicalize().unwrap(), binary);
    assert_eq!(binary.parent().unwrap().file_name().unwrap(), "release");
    let operator_sha = sha(&read(&binary, PACK_LIMIT));
    assert_ne!(
        run.canonicalize().unwrap(),
        reference.canonicalize().unwrap()
    );
    fs::create_dir(root).unwrap();

    let mut fresh = Archive::new(run);
    let mut original = Archive::new(reference);
    let mut cases = Vec::new();
    let mut expected = Vec::new();
    for end in ENDS {
        let (new, actual, weights) = fresh.inspect(end);
        let (old, control, old_weights) = original.inspect(end);
        assert_eq!(new["format"], "emo.c040.campaign-chunk.v3");
        assert_eq!(old["format"], "emo.c040.campaign-chunk.v1");
        assert_eq!(new["execution"]["executing_binary_sha256"], operator_sha);
        assert_eq!(new["training"]["last_update"], end);
        assert_eq!(weights, old_weights);
        assert_eq!(actual, control, "AdamW at {end}");
        for key in ["updates", "weights_sha256", "source", "tick"] {
            assert_eq!(new[key], old[key], "{end}: {key}");
        }
        for i in 2..=4 {
            assert_eq!(new["payload_sha256"][i], old["payload_sha256"][i]);
        }
        expected.push(json!({
            "end":end, "matched_weights_sha256":new["weights_sha256"],
            "matched_forward_sha256":new["payload_sha256"][2],
            "matched_source_sha256":new["payload_sha256"][3],
            "matched_updates":new["updates"]
        }));
        cases.push(json!({
            "end":end, "stage":stage(end).0, "time":stage(end).1,
            "run_manifest_sha256":fresh.parent, "reference_manifest_sha256":original.parent,
            "run_payload_sha256":new["payload_sha256"], "reference_payload_sha256":old["payload_sha256"],
            "execution":new["execution"], "training":new["training"],
            "weights_sha256":new["weights_sha256"], "updates_sha256":digest(&new["updates"]),
            "paths":actual.len(), "moments_sha256":digest(&actual), "moments":actual
        }));
    }
    assert_eq!(original.parent, ORIGINAL_END);
    for (path, (_, shape)) in &fresh.layout {
        assert_eq!(&original.layout[path].1, shape);
    }

    // compare-prefix validates both full chains, then restores the requested
    // position on each side. Keep its exact result and success receipt.
    for ((end, case), result) in ENDS.into_iter().zip(&mut cases).zip(expected) {
        let stdout = root.join(format!("{end:03}.stdout"));
        let stderr = root.join(format!("{end:03}.stderr"));
        let status = Command::new(&binary)
            .env("RAYON_NUM_THREADS", "1")
            .arg("compare-prefix")
            .arg(run)
            .arg(reference)
            .arg(end.to_string())
            .stdout(File::create_new(&stdout).unwrap())
            .stderr(File::create_new(&stderr).unwrap())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0), "see {}", stderr.display());
        let out = read(&stdout, JSON_LIMIT);
        let err = read(&stderr, JSON_LIMIT);
        let receipt: Value = serde_json::from_slice(&err).unwrap();
        assert_eq!(receipt["operation"], "compare-prefix");
        assert_eq!(receipt["registration_sha256"], PLAN_HASH);
        assert_eq!(receipt["engine"], case["execution"]);
        assert_eq!(receipt["result_sha256"], digest(&result));
        assert_eq!(out, format!("{result:#}\n").as_bytes());
        for (archive, field) in [
            (run, "run_manifest_sha256"),
            (reference, "reference_manifest_sha256"),
        ] {
            let manifest = archive.join(format!("chunk-{end:03}/manifest.json"));
            assert_eq!(sha(&read(&manifest, JSON_LIMIT)), case[field]);
        }
        case["rc"] = json!(status.code());
        case["stdout_sha256"] = json!(sha(&out));
        case["stderr_sha256"] = json!(sha(&err));
        println!("matched position {end:03}, {} AdamW paths", case["paths"]);
    }
    assert_eq!(sha(&read(&binary, PACK_LIMIT)), operator_sha);
    let summary = json!({
        "operator":binary,"operator_sha256":operator_sha,"registration_sha256":PLAN_HASH,
        "run":run,"reference":reference,"case_count":cases.len(),"cases":cases,
        "run_layout":fresh.layout, "reference_layout":original.layout
    });
    let evidence = serde_json::to_vec_pretty(&summary).unwrap();
    fs::write(root.join("audit.json"), &evidence).unwrap();
    println!("{} pairs, audit SHA-256 {}", cases.len(), sha(&evidence));
}

fn tiny(end: usize, offset: u64, bit: u32) -> Moments {
    let (group, time) = stage(end);
    let mut tensors = vec![];
    let mut layout = Layout::new();
    for (i, path) in active(group).into_iter().enumerate() {
        let id = i as u64 + offset;
        let shape = if path.ends_with(".bias") {
            vec![1]
        } else {
            vec![1, 1]
        };
        for n in 1..=2 {
            let mut bits = (n as f32).to_bits();
            if i == 0 && n == 2 {
                bits ^= bit;
            }
            tensors.push(Tensor::new(
                format!("{id}.momentum.moment_{n}"),
                DType::F32,
                shape.clone(),
                Some(id),
                Bytes::from_bytes_vec(bits.to_le_bytes().to_vec()),
            ));
        }
        layout.insert(path, (id, shape));
    }
    let mut writer = Writer::new(tensors);
    for (path, (id, shape)) in &layout {
        writer = writer
            .with_metadata(&id.to_string(), path)
            .with_scalar(&format!("{id}.__rank"), Scalar::UInt(shape.len() as u64))
            .with_scalar(&format!("{id}.momentum.time"), Scalar::UInt(time));
    }
    moments(
        Reader::from_bytes(writer.into_bytes().unwrap()).unwrap(),
        &layout,
        end,
    )
}

#[test]
fn campaign_moments() {
    assert_eq!(Plan::registered().unwrap().chunk_ends, ENDS);
    for (end, clock) in [(1, 1), (64, 64), (68, 4), (72, 8), (73, 1), (74, 2)] {
        let control = tiny(end, 10, 0);
        assert!(control.values().all(|(_, time, _)| *time == clock));
        assert_eq!(control, tiny(end, 100, 0));
        assert_ne!(control, tiny(end, 100, 1));
    }
    match [
        "EMO_ADAM_RUN",
        "EMO_ADAM_REFERENCE",
        "EMO_ADAM_OPERATOR",
        "EMO_ADAM_ROOT",
    ]
    .map(|key| env::var_os(key).map(PathBuf::from))
    {
        [None, None, None, None] => println!("offline BurnPack controls only"),
        [Some(run), Some(reference), Some(operator), Some(root)] => {
            audit(&run, &reference, &operator, &root)
        }
        _ => panic!("incomplete post-training AdamW audit configuration"),
    }
}
