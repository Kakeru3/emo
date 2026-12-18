//! Prospectively registered research comparison of one issued request per branch.
use super::*;
use burn::optim::{AdamWConfig, ModuleOptimizer};
use checkpoint::{file_hash, publish, weight_hash};
use serde_json::{Value, json};
use std::{fs, path::Path};
mod fit;
mod optimizer;
mod proof;
pub use proof::{cold_comparison, verify_counts};
pub mod evaluation;
use fit::Controls;
type Result<T> = std::result::Result<T, String>;
const DESIGN: &[u8] = include_bytes!("../profiles/single-request-v1.md");
const SPEC: &[u8] = include_bytes!("../profiles/single-request-v1.json");
const ORACLE: &str = include_str!("../profiles/single-request-oracle-v1.tsv");
const REGISTRATION: &str = "emo.c040.single-request.registration.v4";
const ORIGINAL: &str = "169b487e6608b97fd4c519342ef580456d70fba93f0f73523773e508e0bdf929";
const WEIGHTS: &str = "7ee0191cef38e849cbe319214d9ce15e072d44e98e5b005e45ab23ec2be0ec29";
const BOUNDARIES: [usize; 4] = [1, 2, 16, 32];
const PAYLOADS: [&str; 4] = [
    "correct.bpk",
    "correct-adam.bpk",
    "control.bpk",
    "control-adam.bpk",
];
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn record(p: &Path, v: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec_pretty(v).map_err(err)?;
    let digest = cycle_encoder::sha(&bytes);
    fs::write(p, bytes).map_err(err)?;
    if file_hash(p)? != digest {
        return Err("published record differs from producer bytes".into());
    }
    Ok(digest)
}
pub fn evaluator_path() -> Result<std::path::PathBuf> {
    Ok(match std::env::var_os("EMO_SINGLE_REQUEST_EVALUATOR") {
        Some(path) => path.into(),
        None => std::env::current_exe()
            .map_err(err)?
            .with_file_name("single-request-evaluate"),
    })
}
fn registration(archive: &Path, trainer: &str, evaluator: &str) -> Result<Value> {
    if cycle_encoder::sha(DESIGN)
        != "d10d72027e370879c4bd88c00e48485cf933effcacfe3927c1a4d70daaeb6790"
        || cycle_encoder::sha(SPEC)
            != "8a22e6b1eef9ff5a1d83ba77af5f4e95ce9504301e499c72efba1d895f3e6585"
        || cycle_encoder::sha(ORACLE.as_bytes())
            != "bba69833b181eba5f1da272babb0aa49099c06f597b1b527e2242beacb796c52"
    {
        return Err("study registration digest mismatch".into());
    }
    let parent_sources = registered_campaign_sources()?;
    let (_, freeze, lineage) = campaign::frozen_lineage(archive)?;
    if freeze["completed"] != 74
        || freeze["registration_sha256"] != campaign::PLAN_HASH
        || freeze["weights_sha256"] != WEIGHTS
        || (freeze["final_manifest_sha256"] != ORIGINAL
            && (lineage.root_training_id.is_none() || lineage.unrecorded_prefix_updates != 0))
    {
        return Err(
            "expected the original registered archive or recorded training from zero".into(),
        );
    }
    let (_, controls) = oracle()?;
    let mut engine = campaign::Engine::current()?;
    engine.executing_binary_sha256 = trainer.to_owned();
    Ok(
        json!({"format":REGISTRATION,"protocol_sha256":cycle_encoder::sha(DESIGN),"task_sha256":cycle_encoder::sha(SPEC),
        "parent":freeze,"parent_sources":parent_sources,"training_lineage":lineage,"study_operator_sources":source_hashes(),"registered_trainer":engine,
        "parent_reader_profile_sha256":cycle_encoder::sha(PARENT_READER),"evaluation_sources":evaluation::sources(),
        "registered_evaluator_sha256":evaluator,"arm_order":["correct","control"],
        "boundary_confirmation":"require caller-held registration or preceding trainer manifest SHA-256; verify both transitions and AdamW at each published step",
        "h8_current_missing":"count missing observed current values by channel over all origins independently of target and control availability",
        "h8_reference_report_sha256":evaluation::H8_REPORT,"h8_reference_train_only_sha256":evaluation::H8_FIT,
        "assessment":"seal scorer source, executable, two final transitions, parent and train controls before first validation initialization",
        "train_oracle_sha256":cycle_encoder::sha(ORACLE.as_bytes()),"train_effect_controls":controls,
        "mean_delta":controls.means(),"objective_names":training::LOSS_NAMES,"objective_weights":training::LOSS_WEIGHTS,
        "checkpoint_boundaries":BOUNDARIES,"family_order":families(),"seed":713,"branch_origin_rule":"98+100*j,99+100*j; j=0..7",
        "correspondence_control":"swap both complete endpoint teachers if (family+j)%2==1","optimizer":"fresh Burn 0.22.1 AdamWConfig::new() on transition only","lr":training::LR,
        "qualification":"NOT_QUALIFIED","live_authority":false,"test_access":false}),
    )
}
// These pins identify the R6 reader. Historical writers are accounted for by lineage.
const PARENT_READER: &[u8] = include_bytes!("../profiles/single-request-parent-r6.json");

fn compiled_campaign_sources() -> Value {
    let sha = cycle_encoder::sha;
    json!({
        "package_manifest":sha(include_bytes!("../Cargo.toml")),
        "campaign":sha(include_bytes!("campaign.rs")),
        "binding":sha(include_bytes!("campaign/binding.rs")),
        "window_loss":sha(include_bytes!("campaign/update.rs")),
        "window_denominators":sha(include_bytes!("campaign/denominators.rs")),
        "lineage":sha(include_bytes!("campaign/provenance.rs")),
        "checkpoint":sha(include_bytes!("checkpoint.rs")),
        "workspace_manifest":sha(include_bytes!("../../../Cargo.toml")),
        "dependency_lock":sha(include_bytes!("../../../Cargo.lock")),
        "toolchain":sha(include_bytes!("../../../rust-toolchain.toml")),
        "plan":sha(campaign::PLAN),
        "generator":sha(include_bytes!("../../training-data/src/registered_v1.rs")),
        "trainer":sha(include_bytes!("training.rs")),
        "readout":sha(include_bytes!("../registered/bounded.rs")),
        "bounded":sha(include_bytes!("bounded.rs")),
        "encoder":sha(include_bytes!("../../cycle-encoder/src/model.rs")),
        "fork":sha(include_bytes!("../../training-data/src/action_fork.rs"))
    })
}

fn registered_campaign_sources() -> Result<Value> {
    check_reader(PARENT_READER, compiled_campaign_sources())
}

fn check_reader(profile: &[u8], actual: Value) -> Result<Value> {
    if cycle_encoder::sha(profile)
        != "028143f9cf76a9b84e0fc0f2c3f9d831db5935fb4af49f5506e73399cde5b3ce"
    {
        return Err("unexpected pinned parent source contract".into());
    }
    let expected: Value = serde_json::from_slice(profile).map_err(err)?;
    if actual != expected {
        return Err("compiled campaign does not match registered R6 sources".into());
    }
    Ok(actual)
}

fn source_hashes() -> Value {
    let sha = cycle_encoder::sha;
    json!({"workspace_manifest":sha(include_bytes!("../../../Cargo.toml")),"dependency_lock":sha(include_bytes!("../../../Cargo.lock")),
        "toolchain":sha(include_bytes!("../../../rust-toolchain.toml")),
        "proof":sha(include_bytes!("single_request/proof.rs")),"fit":sha(include_bytes!("single_request/fit.rs")),"study":sha(include_bytes!("single_request.rs")),
        "optimizer":sha(include_bytes!("single_request/optimizer.rs")),
        "source":sha(include_bytes!("../../cycle-encoder/src/source/single_request.rs")),
        "source_key":sha(include_bytes!("../../cycle-encoder/src/lib.rs")),
        "prefix_encoder":sha(include_bytes!("../../cycle-encoder/src/source.rs")),
        "encoder":sha(include_bytes!("../../cycle-encoder/src/model.rs")),"model":sha(include_bytes!("lib.rs")),
        "fork":sha(include_bytes!("../../training-data/src/action_fork.rs")),"cli":sha(include_bytes!("bin/single-request-study.rs"))})
}

#[test]
fn reader_pins_reject_a_different_implementation_or_profile_before_archive_access() {
    let sources = registered_campaign_sources().unwrap();
    for name in sources.as_object().unwrap().keys() {
        let mut changed = sources.clone();
        changed[name] = Value::String(cycle_encoder::sha(b"replacement"));
        assert!(check_reader(PARENT_READER, changed).is_err(), "{name}");
    }
    let mut incomplete = sources;
    assert!(
        incomplete
            .as_object_mut()
            .unwrap()
            .remove("binding")
            .is_some()
    );
    assert!(check_reader(PARENT_READER, incomplete.clone()).is_err());
    let substitute = serde_json::to_vec(&incomplete).unwrap();
    assert!(check_reader(&substitute, incomplete).is_err());
}
fn families() -> Vec<u32> {
    (0..40).filter(|v| v % 10 < 8).collect()
}
struct Arm {
    transition: Linear,
    opt: ModuleOptimizer,
}
fn parent(archive: &Path) -> Result<Model> {
    let d = Device::flex();
    let m = Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(&d), &d)
        .try_load_file(archive.join("chunk-074/model.bpk"))
        .map_err(err)?
        .valid();
    if weight_hash(&m) != WEIGHTS {
        return Err("unregistered semantic parent weights".into());
    }
    Ok(m)
}
enum Caller {
    Trainer,
    Evaluator,
}
fn committed_registration(archive: &Path, run: &Path, caller: Caller) -> Result<(String, String)> {
    let path = run.join("registration/registration.json");
    let bytes = fs::read(&path).map_err(err)?;
    let saved: Value = serde_json::from_slice(&bytes).map_err(err)?;
    if saved["format"] != REGISTRATION
        || saved["parent_reader_profile_sha256"] != cycle_encoder::sha(PARENT_READER)
        || saved["parent_sources"] != registered_campaign_sources()?
        || saved["evaluation_sources"] != evaluation::sources()
    {
        return Err("registration, implementation or upstream archive changed".into());
    }
    let trainer = saved["registered_trainer"]["executing_binary_sha256"]
        .as_str()
        .ok_or("missing trainer")?;
    let evaluator = saved["registered_evaluator_sha256"]
        .as_str()
        .ok_or("missing evaluator")?;
    let expected = match caller {
        Caller::Trainer => trainer,
        Caller::Evaluator => evaluator,
    };
    if [trainer, evaluator]
        .iter()
        .any(|v| v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()))
        || file_hash(Path::new("/proc/self/exe"))? != expected
        || bytes
            != serde_json::to_vec_pretty(&registration(archive, trainer, evaluator)?)
                .map_err(err)?
    {
        return Err("registration, implementation or upstream archive changed".into());
    }
    Ok((cycle_encoder::sha(&bytes), trainer.to_owned()))
}
pub fn prefix_equivalence(archive: &Path) -> Result<Value> {
    registration(
        archive,
        &file_hash(Path::new("/proc/self/exe"))?,
        &file_hash(&evaluator_path()?)?,
    )?;
    fit::prefix_equivalence(&parent(archive)?)
}
pub fn register(archive: &Path, run: &Path) -> Result<String> {
    let trainer = file_hash(Path::new("/proc/self/exe"))?;
    let v = registration(archive, &trainer, &file_hash(&evaluator_path()?)?)?;
    parent(archive)?;
    fs::create_dir_all(run).map_err(err)?;
    publish(&run.join("registration"), |dir| {
        record(&dir.join("registration.json"), &v)
    })
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    registration_sha256: String,
    parent_sha256: String,
    trainer_sha256: String,
    completed: usize,
    payloads: [String; 4],
    transition_adamw_sha256: [String; 2],
    weights: [String; 2],
    frozen_reassembled_parent: [String; 2],
    updates: Vec<Value>,
    controls: Controls,
}
fn segment(n: usize) -> String {
    format!("after-{n:02}")
}
fn manifests(run: &Path, reg: &str, exe: &str, tip: &str) -> Result<Vec<Chunk>> {
    let mut expected = reg.to_owned();
    let mut chain: Vec<Chunk> = Vec::new();
    let mut gap = false;
    for end in BOUNDARIES {
        let dir = run.join(segment(end));
        if !dir.try_exists().map_err(err)? {
            gap = true;
            continue;
        }
        let path = dir.join("manifest.json");
        let bytes = fs::read(&path).map_err(err)?;
        let chunk: Chunk = serde_json::from_slice(&bytes).map_err(err)?;
        if gap
            || chunk.completed != end
            || chunk.parent_sha256 != expected
            || chunk.registration_sha256 != reg
            || chunk.trainer_sha256 != exe
            || chunk.updates.len() != end
            || chunk.frozen_reassembled_parent != [WEIGHTS, WEIGHTS]
            || chain
                .last()
                .is_some_and(|prev| prev.updates[..] != chunk.updates[..prev.completed])
        {
            return Err("broken checkpoint chain or changed training evidence".into());
        }
        expected = cycle_encoder::sha(&bytes);
        chain.push(chunk);
    }
    if expected != tip {
        return Err("manifest differs from the actual training receipt".into());
    }
    Ok(chain)
}
fn read_chain(
    run: &Path,
    reg: &str,
    exe: &str,
    tip: &str,
    parent: &Model,
) -> Result<(Vec<Chunk>, [Arm; 2])> {
    let chain = manifests(run, reg, exe, tip)?;
    let mut arms = optimizer::fresh(parent);
    for c in &chain {
        arms = optimizer::load(parent, &run.join(segment(c.completed)), c)?;
    }
    proof::observed_support(&chain)?;
    Ok((chain, arms))
}
fn model_for(p: &Model, a: &Arm) -> Model {
    Model {
        transition: a.transition.valid(),
        ..p.clone()
    }
}
type OracleRows = Vec<Vec<Vec<String>>>;
fn oracle() -> Result<(OracleRows, Controls)> {
    let mut rows = vec![vec![]; 40];
    let mut controls = Controls::default();
    for line in ORACLE.lines().skip(1) {
        let v: Vec<String> = line.split('\t').map(str::to_owned).collect();
        if v.len() != 11 {
            return Err("invalid oracle schema".into());
        }
        let family: usize = v[0].parse().map_err(err)?;
        let i = match v[3].as_str() {
            "Eat" => 0,
            "Rest" => 1,
            _ => return Err("bad oracle request".into()),
        };
        for j in 0..2 {
            if v[7 + j] != "." && v[9 + j] != "." {
                controls.count[i][j] += 1;
                controls.sum_milli[i][j] +=
                    v[9 + j].parse::<i64>().map_err(err)? - v[7 + j].parse::<i64>().map_err(err)?;
            }
        }
        rows[family].push(v);
    }
    Ok((rows, controls))
}
fn check_oracle(data: &Value, rows: &[Vec<String>]) -> Result<()> {
    let origins = data["origins"].as_array().ok_or("missing origins")?;
    if rows.len() != 32 || origins.len() != 16 {
        return Err("unexpected train support".into());
    }
    let body_value = |x: &Value| {
        x.as_u64()
            .map_or_else(|| ".".to_string(), |v| v.to_string())
    };
    for (j, origin) in origins.iter().enumerate() {
        for i in 0..2 {
            let b = &origin["outcomes"][i];
            let actions = b["subsequent_actions"]
                .as_array()
                .ok_or("missing subsequent actions")?;
            let action = |v: &Value| v.as_str().unwrap_or_default().to_ascii_lowercase();
            let row = &rows[j * 2 + i];
            let receipt = match b["receipt"].as_bool() {
                Some(true) => "Some(true)",
                Some(false) => "Some(false)",
                None => "None",
            };
            if origin["origin"].as_u64() != row[1].parse().ok()
                || action(&origin["action"]) != row[2].to_ascii_lowercase()
                || action(&b["request"]) != row[3].to_ascii_lowercase()
                || receipt != row[4]
                || actions.len() != 9
                || action(&actions[0]) != row[5].to_ascii_lowercase()
                || action(&actions[8]) != row[6].to_ascii_lowercase()
                || (0..2).any(|c| {
                    body_value(&origin["current"][c]) != row[7 + c]
                        || body_value(&b["end_body"][c]) != row[9 + c]
                })
            {
                return Err(format!(
                    "independent train oracle differs at family {}, origin {}",
                    row[0], row[1]
                ));
            }
        }
    }
    Ok(())
}
pub fn train(archive: &Path, run: &Path, until: usize, tip: &str) -> Result<Value> {
    if !BOUNDARIES.contains(&until) {
        return Err("unsupported checkpoint boundary".into());
    }
    let (reg, exe) = committed_registration(archive, run, Caller::Trainer)?;
    let p = parent(archive)?;
    let (mut chain, mut arms) = read_chain(run, &reg, &exe, tip, &p)?;
    let mut prev = tip.to_owned();
    let mut published = Vec::new();
    let last = chain.pop();
    let n = last.as_ref().map_or(0, |c| c.completed);
    if until <= n {
        return Err("requested optimizer range already published".into());
    }
    let (oracle_rows, full_controls) = oracle()?;
    let mut controls = last
        .as_ref()
        .map(|c| c.controls.clone())
        .unwrap_or_default();
    let mut updates = last.map(|c| c.updates).unwrap_or_default();
    for (idx, family) in families().into_iter().enumerate().take(until).skip(n) {
        let models = arms.each_ref().map(|a| model_for(&p, a));
        let data = fit::generate(&p, &models, family)?;
        check_oracle(&data.audit, &oracle_rows[family as usize])?;
        let correct = fit::update(&p, &mut arms[0], &data, false)?;
        let control = fit::update(&p, &mut arms[1], &data, true)?;
        if correct.counts != control.counts {
            return Err("matched updates have unequal denominators".into());
        }
        controls.add(&data.controls);
        updates.push(json!({"source":data.audit,"correct":correct,"control":control}));
        let end = idx + 1;
        if end == 32 && controls != full_controls {
            return Err("train-derived effect controls changed".into());
        }
        if BOUNDARIES.contains(&end) {
            prev = publish(&run.join(segment(end)), |dir| {
                let (payloads, transition_adamw_sha256) = optimizer::save(&p, dir, &arms, end)?;
                let models = arms.each_ref().map(|a| model_for(&p, a));
                let weights = models.each_ref().map(weight_hash);
                let frozen = models.map(|m| {
                    weight_hash(&Model {
                        transition: p.transition.clone(),
                        ..m
                    })
                });
                if weights.iter().any(|v| v == WEIGHTS) || frozen != [WEIGHTS, WEIGHTS] {
                    return Err("transition update/frozen module mismatch".into());
                }
                let c = Chunk {
                    registration_sha256: reg.clone(),
                    parent_sha256: prev.clone(),
                    trainer_sha256: exe.clone(),
                    completed: end,
                    payloads,
                    transition_adamw_sha256,
                    weights,
                    frozen_reassembled_parent: frozen,
                    updates: updates.clone(),
                    controls: controls.clone(),
                };
                optimizer::load(&p, dir, &c)?;
                record(&dir.join("manifest.json"), &c)
            })?;
            eprintln!("published update {end} manifest SHA-256 {prev}");
            published.push(json!({"completed":end,"manifest_sha256":prev}));
        }
        eprintln!("completed train family {family}, update {end}/32 per arm");
    }
    Ok(
        json!({"first_update":n+1,"last_update":until,"updates_per_arm_this_call":until-n,"last_manifest_sha256":prev,"published":published,"registration_sha256":reg}),
    )
}
pub struct Sealed {
    pub models: [Model; 3],
    pub mean_delta: [[Option<f64>; 2]; 2],
}
fn sealed(archive: &Path, run: &Path, manifest: &str, caller: Caller) -> Result<(Value, Sealed)> {
    let (reg, exe) = committed_registration(archive, run, caller)?;
    let p = parent(archive)?;
    let (chain, arms) = read_chain(run, &reg, &exe, manifest, &p)?;
    let c = chain
        .last()
        .filter(|v| v.completed == 32)
        .ok_or("both conditions must complete 32 updates")?;
    let [correct, control] = arms.each_ref().map(|a| model_for(&p, a));
    if c.controls != oracle()?.1 || [weight_hash(&correct), weight_hash(&control)] != c.weights {
        return Err("mismatched final conditions or train-only controls".into());
    }
    let v = json!({"format":"emo.c040.single-request.seal.v3","registration_sha256":reg,"manifest_sha256":manifest,"models_correct_control_parent":[c.weights[0],c.weights[1],WEIGHTS],"controls":c.controls,
        "mean_delta":c.controls.means(),"completed_per_arm":32,"pairs":512,"qualification":"NOT_QUALIFIED","live_authority":false});
    Ok((
        v,
        Sealed {
            models: [correct, control, p],
            mean_delta: c.controls.means(),
        },
    ))
}
pub fn seal(archive: &Path, run: &Path, expected_manifest: &str) -> Result<String> {
    let (v, _) = sealed(archive, run, expected_manifest, Caller::Trainer)?;
    publish(&run.join("sealed"), |dir| {
        record(&dir.join("seal.json"), &v)
    })
}
pub fn open_seal(archive: &Path, run: &Path, expected_seal_sha256: &str) -> Result<Sealed> {
    let path = run.join("sealed/seal.json");
    let bytes = fs::read(&path).map_err(err)?;
    if cycle_encoder::sha(&bytes) != expected_seal_sha256 {
        return Err("unacknowledged seal".into());
    }
    let saved: Value = serde_json::from_slice(&bytes).map_err(err)?;
    let needed = saved["manifest_sha256"]
        .as_str()
        .ok_or("seal missing final training manifest")?;
    let (v, s) = sealed(archive, run, needed, Caller::Evaluator)?;
    if bytes != serde_json::to_vec_pretty(&v).map_err(err)? {
        return Err("seal differs from verified manifest and weights".into());
    }
    Ok(s)
}

#[cfg(test)]
mod receipt_tests {
    use super::*;

    #[test]
    fn previous_registration_and_unknown_seal_fail_before_any_input() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let absent = dir.join("absent");
        fs::create_dir(dir.join("registration")).unwrap();
        record(
            &dir.join("registration/registration.json"),
            &json!({"format":"emo.c040.single-request.registration.v3"}),
        )
        .unwrap();
        assert_eq!(
            committed_registration(&absent, dir, Caller::Trainer).unwrap_err(),
            "registration, implementation or upstream archive changed"
        );
        fs::create_dir(dir.join("sealed")).unwrap();
        record(&dir.join("sealed/seal.json"), &json!({})).unwrap();
        assert_eq!(
            open_seal(&absent, dir, "different").err().as_deref(),
            Some("unacknowledged seal")
        );
    }

    #[test]
    fn replacing_either_arm_and_rebuilding_every_downstream_hash_breaks_trainer_receipt() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let sha = cycle_encoder::sha;
        let registration = sha(b"registration");
        let trainer = sha(b"trainer");
        assert!(
            manifests(dir, &registration, &trainer, &registration)
                .unwrap()
                .is_empty()
        );
        let publish_fake = |swapped_at: usize| {
            let mut previous = registration.clone();
            for n in BOUNDARIES {
                let path = dir.join(segment(n));
                fs::create_dir_all(&path).unwrap();
                let mut payloads = PAYLOADS.map(|name| sha(format!("{name}/{n}").as_bytes()));
                let mut state = [
                    sha(format!("arm-A/{n}").as_bytes()),
                    sha(format!("arm-B/{n}").as_bytes()),
                ];
                if swapped_at == n {
                    payloads.swap(1, 3);
                    state.swap(0, 1);
                }
                let c = Chunk {
                    registration_sha256: registration.clone(),
                    parent_sha256: previous,
                    trainer_sha256: trainer.clone(),
                    completed: n,
                    payloads,
                    transition_adamw_sha256: state,
                    weights: [sha(b"left"), sha(b"right")],
                    frozen_reassembled_parent: [WEIGHTS.to_owned(), WEIGHTS.to_owned()],
                    updates: vec![Value::Null; n],
                    controls: Controls::default(),
                };
                previous = record(&path.join("manifest.json"), &c).unwrap();
            }
            previous
        };
        let issued = publish_fake(0);
        assert_eq!(
            manifests(dir, &registration, &trainer, &issued)
                .unwrap()
                .len(),
            4
        );
        for n in BOUNDARIES {
            let forged = publish_fake(n);
            assert_ne!(issued, forged);
            assert!(manifests(dir, &registration, &trainer, &issued).is_err());
        }
    }
}
