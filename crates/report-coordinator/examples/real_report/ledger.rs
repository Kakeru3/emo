//! Typed receipts are replayed in script order. No command from the
//! recorded output is ever run.
pub use super::inventory::{Plan, hex};
use super::inventory::{checkout_head, valid_dir};
use super::*;
use system::{Host, PG, ROOT, Space, entries, private_dir, read_file, save};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Started {
    plan: String,
    parent: u32,
    entered: Stamp,
    at: Stamp,
    space: Space,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation<T> {
    from: Stamp,
    value: T,
    to: Stamp,
}

pub struct Trial {
    pub plan: Plan,
    root: PathBuf,
    pub contracts: Contracts,
    pub replay: bool,
    pub parent: u32,
    pub cursor: u64,
    pub start: u64,
    pub first: u64,
    seq: u32,
    pub logins: BTreeMap<String, String>,
    pub pids: BTreeSet<u32>,
    pub launches: BTreeMap<String, usize>,
    pub executes: usize,
    pub inferences: usize,
}
impl Trial {
    fn new(root: &Path, plan: Plan, b: &Started, replay: bool) -> Result<Self> {
        require!(
            runner::valid_pid(b.parent)
                && b.entered.ns <= b.space.at.ns
                && b.space.at.ns <= b.at.ns
                && b.at.ns - b.entered.ns < 480 * SECOND,
            "invalid start record"
        );
        b.space.check(b.entered.ns, plan.setup, false)?;
        Ok(Self {
            plan,
            root: root.into(),
            contracts: Contracts::new()?,
            replay,
            parent: b.parent,
            cursor: b.at.ns,
            start: b.entered.ns,
            first: b.at.ns,
            seq: 0,
            logins: BTreeMap::new(),
            pids: BTreeSet::new(),
            launches: BTreeMap::new(),
            executes: 0,
            inferences: 0,
        })
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.plan.dir.join(name)
    }
    pub fn seq(&self) -> u32 {
        self.seq
    }
    pub fn event<T: Serialize + DeserializeOwned>(
        &mut self,
        name: &str,
        take: impl FnOnce(&Trial) -> Result<T>,
    ) -> Result<T> {
        self.seq += 1;
        let p = self
            .root
            .join("proof")
            .join(format!("{:04}-{name}.json", self.seq));
        let obs: Observation<T> = if self.replay {
            strict(&read_file(&p, MAX_FILE)?)?
        } else {
            system::active()?;
            let from = now()?;
            let value = take(self)?;
            let obs = Observation {
                from,
                value,
                to: now()?,
            };
            let raw = serde_json::to_vec(&obs)?;
            require!(!self.contains_secret(&raw), "credential in evidence");
            save(&p, &raw)?;
            obs
        };
        self.first = obs.from.ns;
        require!(
            self.cursor <= self.first
                && self.first <= obs.to.ns
                && obs.to.ns - self.start < 480 * SECOND,
            "out-of-order observation"
        );
        self.cursor = obs.to.ns;
        Ok(obs.value)
    }
    pub fn contains_secret(&self, bytes: &[u8]) -> bool {
        std::str::from_utf8(bytes).map_or(true, |s| {
            self.logins.values().any(|v| !v.is_empty() && s.contains(v))
        })
    }
    pub fn login(&mut self, name: &str) -> Result<()> {
        let secret = if self.replay {
            String::new()
        } else {
            let s = fs::read_to_string("/proc/sys/kernel/random/uuid")?
                .trim()
                .to_owned();
            require!(
                s.len() == 36
                    && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                    && !self.logins.values().any(|k| k == &s),
                "secret generation failed"
            );
            s
        };
        require!(
            self.logins.insert(name.into(), secret).is_none(),
            "reused login"
        );
        Ok(())
    }
    pub fn secret(&self, name: &str) -> Result<&str> {
        require!(!self.replay, "no credentials in verification");
        self.logins
            .get(name)
            .map(String::as_str)
            .ok_or("unknown login".into())
    }
    pub fn dsn(&self, login: &str) -> Result<String> {
        Ok(format!(
            "host={} port={PORT} dbname=postgres user={login} password={} connect_timeout=3",
            self.path("s").display(),
            self.secret(login)?
        ))
    }
    pub fn step(&mut self, name: &str, expected: Value) -> Result<()> {
        let actual: Value = self.event(name, |_| Ok(expected.clone()))?;
        require!(actual == expected, "mismatched fixed observation");
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Item {
    length: u64,
    digest: String,
}
fn inventory(root: &Path) -> Result<BTreeMap<String, Item>> {
    let proof = root.join("proof");
    let mut out = BTreeMap::new();
    let mut length = 0;
    for name in entries(&proof)? {
        require!(
            name.ends_with(".json")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b)),
            "unexpected evidence name"
        );
        let bytes = read_file(&proof.join(&name), MAX_FILE)?;
        length += bytes.len() as u64;
        require!(length < 512 * MIB, "oversize evidence");
        out.insert(
            format!("proof/{name}"),
            Item {
                length: bytes.len() as u64,
                digest: sha256(&bytes),
            },
        );
    }
    Ok(out)
}
// This check is independent of event emission and runs even on an
// interrupted or partially started trial, after direct handles are dropped.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Cleanup {
    reaped_without_orphans: bool,
    no_postmaster_file: bool,
    socket_clear: bool,
    password_file_removed: bool,
}
impl Cleanup {
    fn read(root: &Path, reaped_without_orphans: bool) -> Self {
        let absent = |s: &str| root.join(s).try_exists().is_ok_and(|exists| !exists);
        Self {
            reaped_without_orphans,
            no_postmaster_file: absent("data/postmaster.pid"),
            socket_clear: absent("s")
                || entries(&root.join("s")).is_ok_and(|names| names.is_empty()),
            password_file_removed: absent("tmp/init.password"),
        }
    }
    fn check(&self) -> Result<()> {
        require!(
            self.reaped_without_orphans
                && self.no_postmaster_file
                && self.socket_clear
                && self.password_file_removed,
            "incomplete child, password or database cleanup"
        );
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct End {
    plan: String,
    start: String,
    files: BTreeMap<String, Item>,
    cleanup: Cleanup,
    completed: bool,
    result: Value,
    resources: Vec<Space>,
    last: Space,
    terminal: Stamp,
}
fn boundaries(b: &Started, e: &End, setup: bool, cursor: u64) -> Result<()> {
    let mut t = b.at.ns;
    require!(
        !e.resources.is_empty() && e.resources.len() <= 1200,
        "no bounded resource evidence"
    );
    for sample in &e.resources {
        sample.check(b.entered.ns, setup, false)?;
        require!(
            (t..=t.saturating_add(3 * SECOND)).contains(&sample.at.ns),
            "resource sample gap"
        );
        t = sample.at.ns;
    }
    e.last.check(b.entered.ns, setup, true)?;
    require!(
        t <= e.last.at.ns
            && cursor <= e.last.at.ns
            && e.last.at.ns <= e.terminal.ns
            && e.terminal.ns - b.entered.ns < 600 * SECOND
            && e.terminal.ns - t < 20 * SECOND,
        "late completion or missing samples"
    );
    Ok(())
}
fn exclusive(root: &Path, id: &str, setup: bool, entered: Stamp) -> Result<(Started, Vec<u8>)> {
    let space = Space::read(root)?;
    space.check(entered.ns, setup, false)?;
    let b = Started {
        plan: id.into(),
        parent: std::process::id(),
        entered,
        at: now()?,
        space,
    };
    let raw = serde_json::to_vec(&b)?;
    save(&root.join("start.json"), &raw)?;
    Ok((b, raw))
}

fn execute(plan: Plan, id: &str, entered: Stamp) -> Result<()> {
    let root = plan.dir.clone();
    let setup = plan.setup;
    let (b, raw) = exclusive(&root, id, setup, entered)?;
    system::install()?;
    mkdir(&root.join("proof"))?;
    let monitor = system::Monitor::start(root.clone(), b.entered.ns, setup);
    let mut trial = Trial::new(&root, plan, &b, false)?;
    let outcome = (|| -> Result<Value> {
        for sub in ["s", "tmp", "commands", "work"] {
            mkdir(&root.join(sub))?;
        }
        let summary = measure::script(&mut trial)?;
        let mut current = trial.plan.clone();
        current.inventory()?;
        require!(current == trial.plan, "assets changed after start");
        trial.step(
            "checked",
            json!({"assets":current.objects,"host":current.host}),
        )?;
        Ok(summary)
    })();
    let cleaned = runner::reap(&root);
    let cleanup = Cleanup::read(&root, cleaned.is_ok());
    let outcome = match cleaned {
        Err(e) => Err(e),
        Ok(()) => outcome.and_then(|v| {
            cleanup.check()?;
            trial.step(
                "cleanup",
                json!({"waitpid":"ECHILD","observed_pids":trial.pids,"orphans":0}),
            )?;
            Ok(v)
        }),
    };
    let files = inventory(&root)?;
    let resources = monitor.finish()?;
    let result = outcome.and_then(|summary| {
        system::active()?;
        require!(files.len() == trial.seq as usize, "evidence count mismatch");
        Ok(summary)
    });
    let mut e = End {
        plan: id.into(),
        start: sha256(&raw),
        files,
        cleanup,
        completed: result.is_ok(),
        result: match result {
            Ok(result) => result,
            Err(err) => {
                let mut reason = err.to_string();
                if trial.contains_secret(reason.as_bytes()) {
                    reason = "redacted child error".into();
                }
                json!({"stopped":trial.seq,"reason":reason})
            }
        },
        resources,
        last: Space::read(&root)?,
        terminal: now()?,
    };
    if let Err(err) = boundaries(&b, &e, setup, trial.cursor) {
        e.completed = false;
        e.result = json!({"stopped":trial.seq,"reason":err.to_string(),"prior":e.result});
    }
    let end = serde_json::to_vec(&e)?;
    save(&root.join("end.json"), &end)?;
    let size = Space::read(&root)?;
    size.check(b.entered.ns, setup, true)?;
    let mut output = json!({"base":inventory::BASE,"head":trial.plan.head,"mode":if setup{"setup-check"}else{"measure"},"dir":root,"completed":e.completed,"result":e.result,
        "terminal_digest":sha256(&end),"used_bytes":size.used,"elapsed_ns":size.at.ns-b.entered.ns});
    if !setup {
        output["E"] = json!(sha256(&end));
    }
    println!("{output}");
    require!(
        e.completed,
        "trial did not complete, partial evidence retained"
    );
    Ok(())
}
pub fn setup() -> Result<()> {
    let entered = now()?;
    let request = env::var("EMO_REPORT_ROOT")?;
    require!(request == ROOT, "unregistered setup root");
    Host::read()?;
    let root = tempfile::Builder::new()
        .prefix("rr")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(ROOT)?
        .keep();
    eprintln!("setup-check artifacts {}", root.display());
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let head = checkout_head(&repo)?;
    let plan = Plan::new(root.clone(), repo, &head, &env::var("EMO_PG17_BIN")?, None)?;
    let raw = serde_json::to_vec(&plan)?;
    save(&root.join("setup-only.json"), &raw)?;
    execute(plan, &sha256(&raw), entered)
}
pub fn prepare(
    dir: &str,
    commit: &str,
    repo: &str,
    pg: &str,
    decoder: &str,
    model: &str,
) -> Result<()> {
    let p = Path::new(dir);
    valid_dir(p)?;
    require!(hex(commit, 40) && pg == PG, "commit or PG tools invalid");
    Host::read()?;
    mkdir(p)?;
    fs::File::open(ROOT)?.sync_all()?;
    let plan = Plan::new(p.into(), repo.into(), commit, pg, Some((decoder, model)))?;
    let raw = serde_json::to_vec(&plan)?;
    save(&p.join("plan.json"), &raw)?;
    println!("{}", json!({"dir":dir,"commit":commit,"P":sha256(&raw)}));
    Ok(())
}
pub fn receipt<T: Serialize + DeserializeOwned>(raw: &[u8], expected: &str) -> Result<T> {
    require!(sha256(raw) == expected, "external digest differs");
    strict(raw)
}
fn approved(root: &Path, p: &str) -> Result<Plan> {
    private_dir(root)?;
    let plan: Plan = receipt(&read_file(&root.join("plan.json"), MAX_FILE)?, p)?;
    require!(!plan.setup, "setup check is not a preparation");
    plan.check()?;
    Ok(plan)
}
pub fn measure(dir: &str, p: &str) -> Result<()> {
    let entered = now()?;
    let root = Path::new(dir);
    valid_dir(root)?;
    let plan = approved(root, p)?;
    require!(
        plan.dir == root && entries(root)? == BTreeSet::from(["plan.json".into()]),
        "not pristine or previously started"
    );
    let mut actual = plan.clone();
    actual.inventory()?;
    require!(actual == plan, "approved paths, host or bytes changed");
    execute(plan, p, entered)
}
pub fn verify(dir: &str, p: &str, e: &str) -> Result<()> {
    let root = Path::new(dir);
    let plan = approved(root, p)?;
    // Both a detached proof-only copy and the original private run
    // directory are supported. Never enter mutable runtime directories.
    let mut names = entries(root)?;
    for name in ["data", "s", "commands", "tmp", "work"] {
        if names.remove(name) {
            private_dir(&root.join(name))?;
        }
    }
    require!(
        names
            == ["plan.json", "start.json", "proof", "end.json"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        "unexpected artifact at proof root"
    );
    let braw = read_file(&root.join("start.json"), MAX_FILE)?;
    let b: Started = strict(&braw)?;
    let end: End = receipt(&read_file(&root.join("end.json"), MAX_FILE)?, e)?;
    require!(
        end.plan == p && b.plan == p && sha256(&braw) == end.start,
        "unrelated terminal record"
    );
    require!(end.files == inventory(root)?, "proof set changed");
    require!(end.completed, "sealed failure, no successful trial");
    end.cleanup.check()?;
    let mut trial = Trial::new(root, plan, &b, true)?;
    let summary = measure::script(&mut trial)?;
    let want = json!({"assets":trial.plan.objects,"host":trial.plan.host});
    trial.step("checked", want)?;
    trial.step(
        "cleanup",
        json!({"waitpid":"ECHILD","observed_pids":trial.pids,"orphans":0}),
    )?;
    require!(
        end.files.len() == trial.seq as usize && summary == end.result,
        "summary or execution count mismatch"
    );
    boundaries(&b, &end, false, trial.cursor)?;
    println!("{}", json!({"verified":true,"P":p,"E":e,"result":summary}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    fn private() -> Result<tempfile::TempDir> {
        Ok(tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?)
    }
    #[test]
    fn exclusive_start_cannot_be_reused_or_overwritten() -> Result<()> {
        let tmp = private()?;
        let p = sha256(b"static ledger control");
        let (_, raw) = exclusive(tmp.path(), &p, true, now()?)?;
        assert!(exclusive(tmp.path(), &p, true, now()?).is_err());
        assert_eq!(read_file(&tmp.path().join("start.json"), MAX_FILE)?, raw);
        Ok(())
    }
    #[test]
    fn cleanup_rejects_unreaped_children_and_residual_files() -> Result<()> {
        let tmp = private()?;
        let root = tmp.path();
        Cleanup::read(root, true).check()?;
        assert!(Cleanup::read(root, false).check().is_err());
        for name in ["s", "tmp", "data"] {
            mkdir(&root.join(name))?;
        }
        for name in ["s/leftover", "tmp/init.password", "data/postmaster.pid"] {
            save(&root.join(name), b"control")?;
            assert!(Cleanup::read(root, true).check().is_err());
            fs::remove_file(root.join(name))?;
        }
        Cleanup::read(root, true).check()
    }
    #[test]
    fn manifest_requires_the_same_bounded_flat_private_files() -> Result<()> {
        let tmp = private()?;
        let root = tmp.path();
        let proof = root.join("proof");
        mkdir(&proof)?;
        let a = proof.join("0001-start.json");
        let b = proof.join("0002-exit.json");
        save(&a, b"1")?;
        let first = inventory(root)?;
        save(&b, b"1")?;
        let second = inventory(root)?;
        assert_ne!(first, second);
        fs::remove_file(&b)?;
        assert_ne!(second, inventory(root)?);
        fs::hard_link(&a, &b)?;
        assert!(inventory(root).is_err());
        fs::remove_file(&b)?;
        symlink(&a, &b)?;
        assert!(inventory(root).is_err());
        fs::remove_file(&b)?;
        mkdir(&b)?;
        assert!(inventory(root).is_err());
        assert!(read_file(&a, 0).is_err());
        Ok(())
    }
}
