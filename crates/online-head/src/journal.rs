use super::*;
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};
use tempfile::NamedTempFile;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Genesis {
    format: String,
    start: u64,
    setup: Setup,
    provider_binary: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Commit {
    revision: u64,
    parent: String,
    time: u64,
    event: Event,
    state: State,
}
fn publish(dir: &Path, file: &str, bytes: &[u8]) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dir.join(file))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
fn lock(dir: &Path) -> Result<File> {
    let f = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(".writer"))?;
    f.lock()?;
    Ok(f)
}
pub fn init(dir: &Path, setup: Setup, start: u64, provider_binary: String) -> Result<State> {
    let state = State::new(setup.clone(), start)?;
    require(valid_hash(&provider_binary), "invalid provider digest")?;
    fs::create_dir_all(dir)?;
    let _lock = lock(dir)?;
    let g = Genesis {
        format: "emo.c055.research-journal.v1".into(),
        start,
        setup,
        provider_binary,
    };
    publish(dir, "genesis.json", &serde_json::to_vec(&g)?)?;
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    File::open(parent)?.sync_all()?;
    Ok(state)
}
fn canonical<T: serde::de::DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T> {
    let t: T = serde_json::from_slice(bytes)?;
    require(
        serde_json::to_vec(&t)? == bytes,
        "noncanonical journal encoding",
    )?;
    Ok(t)
}
fn load(dir: &Path, provider: Option<&Path>, end: Option<u64>) -> Result<(State, String, String)> {
    let raw = fs::read(dir.join("genesis.json"))?;
    let g: Genesis = canonical(&raw)?;
    require(
        g.format == "emo.c055.research-journal.v1" && valid_hash(&g.provider_binary),
        "wrong journal format/provider",
    )?;
    if let Some(bin) = provider {
        require(
            provider::binary_digest(bin)? == g.provider_binary,
            "provider executable digest mismatch",
        )?;
    }
    let mut parent = hash(&g)?;
    let mut state = State::new(g.setup, g.start)?;
    let mut files = fs::read_dir(dir)?
        .map(|f| f.map(|e| e.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.retain(|f| f.to_string_lossy().starts_with("commit-"));
    files.sort();
    for f in files {
        if end == Some(state.revision) {
            break;
        }
        let bytes = fs::read(dir.join(&f))?;
        let c: Commit = canonical(&bytes)?;
        require(
            f == std::ffi::OsStr::new(&format!("commit-{:020}.json", state.revision + 1))
                && c.revision == state.revision + 1
                && c.parent == parent,
            "commit lineage mismatch",
        )?;
        if let Some(bin) = provider {
            let request = match &c.event {
                Event::Issue { role, selected } => {
                    Some((*role, &selected.scope, selected.revision))
                }
                Event::Observe { role, result } => Some((*role, &result.scope, result.revision)),
                _ => None,
            };
            if let Some((r, s, n)) = request {
                require(
                    provider::fetch(bin, s, n, r)? == c.event,
                    "provider evidence differs from archive",
                )?;
            }
        }
        let next = state
            .transition(c.time, &c.event)?
            .ok_or("duplicate event in committed log")?;
        require(
            next == c.state && serde_json::to_vec(&next)? == serde_json::to_vec(&c.state)?,
            "computed head/optimizer/cursor differs from saved state",
        )?;
        parent = hash(&c)?;
        state = next;
    }
    require(
        end.is_none_or(|revision| revision == state.revision),
        "pinned journal prefix missing",
    )?;
    Ok((state, parent, g.provider_binary))
}
pub fn read(dir: &Path, provider: Option<&Path>) -> Result<State> {
    let _lock = lock(dir)?;
    Ok(load(dir, provider, None)?.0)
}
fn transact(
    dir: &Path,
    time: u64,
    expected: Option<u64>,
    event: impl FnOnce(&State, &str) -> Result<Event>,
) -> Result<(State, bool)> {
    let _lock = lock(dir)?;
    let (state, parent, pin) = load(dir, None, None)?;
    let e = event(&state, &pin)?;
    if let Some(expected) = expected {
        require(expected == state.revision, "stale expected commit revision")?;
    }
    let Some(next) = state.transition(time, &e)? else {
        return Ok((state, false));
    };
    let c = Commit {
        revision: next.revision,
        parent,
        time,
        event: e,
        state: next,
    };
    publish(
        dir,
        &format!("commit-{:020}.json", c.revision),
        &serde_json::to_vec(&c)?,
    )?;
    Ok((c.state, true))
}

/// This is the sole durable ingress for predictions and feedback.
pub fn import(
    dir: &Path,
    time: u64,
    role: Role,
    source_revision: u64,
    bin: &Path,
) -> Result<(State, bool)> {
    transact(dir, time, None, |s, pin| {
        require(
            provider::binary_digest(bin)? == pin,
            "provider executable digest mismatch",
        )?;
        provider::fetch(bin, s.setup.scope(role), source_revision, role)
    })
}
pub fn control(
    dir: &Path,
    time: u64,
    expected: Option<u64>,
    event: Event,
) -> Result<(State, bool)> {
    require(
        !matches!(event, Event::Issue { .. } | Event::Observe { .. }),
        "observations require pinned provider",
    )?;
    if matches!(event, Event::Train | Event::Decide { .. }) {
        require(
            expected.is_some(),
            "candidate operations require expected revision",
        )?;
    }
    transact(dir, time, expected, |_, _| Ok(event))
}

/// Recompute one immutable training prefix and independently re-fetch every source
/// selection and result using the operator-supplied pinned provider executable.
pub fn verified_prefix(
    dir: &Path,
    provider: &Path,
    end: Option<u64>,
) -> Result<(State, String, String)> {
    // An intact archived journal may be mounted read-only. The genesis writer
    // already created this lock file, and no new events are published here.
    let reader = File::open(dir.join(".writer"))?;
    reader.lock_shared()?;
    load(dir, Some(provider), end)
}
