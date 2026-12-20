use super::*;
use std::collections::BTreeSet;

const BASE: &str = "crates/training-model/src/resident/cohort/stages";

fn registered() -> BTreeMap<String, String> {
    let mut sources = BTreeMap::new();
    macro_rules! files {
        ($($file:literal),+ $(,)?)=>{$(
            sources.insert($file.to_owned(),sha(include_bytes!(concat!("../../../../../../../",$file))));
        )+};
    }
    files!(
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "crates/training-data/Cargo.toml",
        "crates/training-data/src/lib.rs",
        "crates/training-data/src/registered_v1.rs",
        "crates/cycle-encoder/Cargo.toml",
        "crates/cycle-encoder/profiles/cycle512-v1.json",
        "crates/cycle-encoder/src/lib.rs",
        "crates/cycle-encoder/src/model.rs",
        "crates/cycle-encoder/src/source.rs",
        "crates/training-model/Cargo.toml",
        "crates/training-model/src/lib.rs",
        "crates/training-model/src/training.rs",
        "crates/training-model/src/checkpoint.rs",
        "crates/training-model/src/bounded.rs",
        "crates/training-model/registered/bounded.rs",
        "crates/training-model/src/resident.rs",
        "crates/training-model/examples/verify-cohort/main.rs",
        "crates/training-model/profiles/cohort-train-v1.json",
        "crates/training-model/profiles/cohort-train-v1.md",
        "crates/training-model/src/resident/cohort.rs",
        "crates/training-model/src/resident/cohort/audit.rs",
        "crates/training-model/src/resident/cohort/contract.rs",
        "crates/training-model/src/resident/cohort/evidence.rs",
        "crates/training-model/src/resident/cohort/forecast.rs",
        "crates/training-model/src/resident/cohort/input.rs",
        "crates/training-model/src/resident/cohort/learn.rs",
        "crates/training-model/src/resident/cohort/run.rs",
        "crates/training-model/src/resident/cohort/stream.rs",
        "crates/training-model/src/resident/cohort/tests.rs",
        "crates/training-model/src/resident/cohort/world.rs",
        "crates/training-model/src/resident/cohort/world/tests.rs",
        "crates/training-model/src/resident/cohort/independent.rs",
        "crates/training-model/src/resident/cohort/independent/input.rs",
        "crates/training-model/src/resident/cohort/independent/series.rs",
        "crates/training-model/src/resident/cohort/independent/requests.rs",
        "crates/training-model/src/resident/cohort/independent/tests.rs",
        "crates/training-model/profiles/cohort-stages-v1.json",
        "crates/training-model/profiles/cohort-stages-v1.md",
        "crates/training-model/src/bin/cohort-stages.rs",
        "crates/training-model/src/resident/cohort/stages.rs",
        "crates/training-model/src/resident/cohort/stages/protocol.rs",
        "crates/training-model/src/resident/cohort/stages/protocol/sources.rs",
        "crates/training-model/src/resident/cohort/stages/protocol/tests.rs",
        "crates/training-model/src/resident/cohort/stages/storage.rs",
        "crates/training-model/src/resident/cohort/stages/storage/fs.rs",
        "crates/training-model/src/resident/cohort/stages/storage/tests.rs",
        "crates/training-model/src/resident/cohort/stages/storage/negative.rs",
        "crates/training-model/src/resident/cohort/stages/supervisor.rs",
        "crates/training-model/src/resident/cohort/stages/supervisor/process.rs",
        "crates/training-model/src/resident/cohort/stages/cli.rs",
        "crates/training-model/src/resident/cohort/stages/engine.rs",
        "crates/training-model/src/resident/cohort/stages/stream.rs",
        "crates/training-model/src/resident/cohort/stages/packs.rs",
        "crates/training-model/src/resident/cohort/stages/infer.rs",
        "crates/training-model/src/resident/cohort/stages/engine/tests.rs",
        "crates/training-model/src/resident/cohort/stages/engine/negative.rs",
        "crates/training-model/src/resident/cohort/stages/independent.rs",
        "crates/training-model/src/resident/cohort/stages/independent/features.rs",
        "crates/training-model/src/resident/cohort/stages/independent/numeric.rs",
        "crates/training-model/src/resident/cohort/stages/independent/weights.rs",
        "crates/training-model/src/resident/cohort/stages/independent/tests.rs",
    );
    sources
}

fn visit(root: &Path, base: &Path, paths: &mut BTreeSet<String>) -> Result<()> {
    for e in fs::read_dir(base).map_err(err)? {
        let e = e.map_err(err)?;
        let ty = e.file_type().map_err(err)?;
        if ty.is_dir() {
            visit(root, &e.path(), paths)?;
        } else if ty.is_file() {
            paths.insert(
                e.path()
                    .strip_prefix(root)
                    .map_err(err)?
                    .to_str()
                    .ok_or("non UTF-8 source")?
                    .into(),
            );
        } else {
            return Err("unexpected implementation link".into());
        }
    }
    Ok(())
}

pub(super) fn collect() -> Result<BTreeMap<String, String>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(err)?;
    let sources = registered();
    let mut paths = BTreeSet::new();
    visit(&root, &root.join(BASE), &mut paths)?;
    if !paths
        .iter()
        .eq(sources.keys().filter(|k| Path::new(k).starts_with(BASE)))
    {
        return Err("unregistered stage implementation".into());
    }
    for (name, pin) in &sources {
        let path = root.join(name);
        if !path.symlink_metadata().map_err(err)?.is_file()
            || path.canonicalize().map_err(err)? != path
            || sha(&fs::read(path).map_err(err)?) != *pin
        {
            return Err(format!("implementation bytes {name}"));
        }
    }
    Ok(sources)
}
