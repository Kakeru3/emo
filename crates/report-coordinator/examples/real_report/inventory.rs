//! Fixed artifacts. The approved release contains the scripts, schema and
//! exact interpreter governing the order of all dynamic observations.
use super::*;
use system::{Host, MOUNT, PG, ROOT, private_dir};
const PG_REAL: &str = "/nix/store/h9l8gjf4qp5rz73f973d0zjqi10wm5dj-postgresql-17.12/bin";
const DECODER: &str = "sha256:b1d24dcab32f1e1fcdf4f76b74c12554d98d942f95041f5e7bb2dba8a99f3fb0";
pub const BASE: &str = "9430692087d033cae1ca54f53e270c78536a1b13";
const BINS: [&str; 7] = [
    "reference-run",
    "emo-workspace-core",
    "episode-memory",
    "worker-rpc",
    "report-coordinator",
    "examples/lab-pki",
    "examples/real-report",
];
const TOOLS: [&str; 4] = ["postgres", "psql", "initdb", ".initdb-wrapped"];

fn assets() -> BTreeMap<&'static str, String> {
    macro_rules! list{
        ($($p:literal),*$(,)?)=>{BTreeMap::from([$(($p,sha256(include_bytes!(concat!("../../../../",$p))))),*])}
    }
    list!(
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "crates/report-coordinator/Cargo.toml",
        "crates/report-coordinator/Cargo.lock",
        "crates/reference-run/Cargo.toml",
        "crates/body-life/Cargo.toml",
        "crates/online-head/Cargo.toml",
        "crates/workspace-core/Cargo.toml",
        "crates/episode-memory/Cargo.toml",
        "crates/language-worker/Cargo.toml",
        "crates/worker-rpc/Cargo.toml",
        "crates/contracts/Cargo.toml",
        "crates/persistence/Cargo.toml",
        "crates/value-formation/Cargo.toml",
        "docs/05_contracts.schema.json",
        "docs/06_reference_config.json",
        "docs/06_reference_config.schema.json",
        "docs/08_core_payloads.schema.json",
        "docs/14_rpc_contract.proto",
        "docs/SHA256SUMS.txt",
        "crates/observer/annotation/install.sql",
        "crates/post-reflection/sql/install.sql",
        "crates/episode-memory/sql/install.sql",
        "crates/episode-memory/sql/recall_v2.sql",
        "crates/episode-memory/sql/observer_history.sql",
        "crates/episode-memory/sql/enroll.sql",
        "crates/worker-rpc/sql/install.sql",
        "crates/worker-rpc/sql/enroll.sql",
        "crates/worker-rpc/sql/guard.sql",
        "crates/report-coordinator/sql/install.sql",
        "crates/report-coordinator/sql/enroll.sql",
        "crates/persistence/migrations/0001_state_store.sql",
        "crates/persistence/migrations/0002_enqueue_admission.sql",
        "crates/report-coordinator/src/lib.rs",
        "crates/report-coordinator/src/contract.rs",
        "crates/report-coordinator/src/clock.rs",
        "crates/report-coordinator/src/journal.rs",
        "crates/report-coordinator/src/journal/body.rs",
        "crates/report-coordinator/src/journal/policy.rs",
        "crates/report-coordinator/examples/real-report.rs",
        "crates/report-coordinator/examples/real_report/inventory.rs",
        "crates/report-coordinator/examples/real_report/ledger.rs",
        "crates/report-coordinator/examples/real_report/system.rs",
        "crates/report-coordinator/examples/real_report/runner.rs",
        "crates/report-coordinator/examples/real_report/db.rs",
        "crates/report-coordinator/examples/real_report/source.rs",
        "crates/report-coordinator/examples/real_report/life.rs",
        "crates/report-coordinator/examples/real_report/sampling.rs",
        "crates/report-coordinator/examples/real_report/audit.rs",
        "crates/report-coordinator/examples/real_report/measure.rs"
    )
}
// Independent of the hash of this build's bundled sources. These are
// the seven R3 reference files ratified for D-T10d-01.
pub fn delivery_pins() -> Result<()> {
    let files = assets();
    for (key, hex) in [
        (
            "src/lib.rs",
            "808a6fc3b348d66b611f14723409cde3fd9ef190eb5b534e04072dd91c91f528",
        ),
        (
            "sql/install.sql",
            "f1cd971c0e9a43fc5d4713deab8200561f8f565b9e670d1ee3db40f706c6f436",
        ),
        (
            "src/clock.rs",
            "b31035b94d12df2d57294e99e90cb1b22d98247987fb2c0a392e036bc5c3972b",
        ),
        (
            "src/journal.rs",
            "b7664b385281e96896553c744faece97b922af455ec779cd05c9bdac79c13d9c",
        ),
        (
            "src/journal/body.rs",
            "dcae32f98d9034c58df7739f27acf7577aa728c2bbab7ecb2b13e6fd3a2542e4",
        ),
        (
            "src/journal/policy.rs",
            "bea165a9fc14596ce2c86dbcf85fd3c3a4c0cce19ab345cc50593f62912f476a",
        ),
        (
            "src/contract.rs",
            "833475aae84970177ea601361d84a402472c3397046ebc23e09084335bcb1c85",
        ),
    ] {
        let path = format!("crates/report-coordinator/{key}");
        require!(
            files.get(path.as_str()) == Some(&format!("sha256:{hex}")),
            "unregistered delivery revision"
        );
    }
    Ok(())
}
fn policy(setup: bool) -> Value {
    let mut p = json!({"contract":"reference-report-trial/1","design":"emotion-ai-2026-12-08-v2","schema_version":2,
        "mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","C17":"NOT_RUN",
        "baseline":BASE,"toolchain":"1.100.1 locked offline release","pg":"17.12 raw Unix SCRAM synchronous",
        "runner":sha256(include_bytes!("../real-report.rs")),
        "procedure":[sha256(include_bytes!("inventory.rs")),sha256(include_bytes!("ledger.rs")),sha256(include_bytes!("system.rs")),sha256(include_bytes!("runner.rs")),
            sha256(include_bytes!("db.rs")),sha256(include_bytes!("life.rs")),sha256(include_bytes!("source.rs")),
            sha256(include_bytes!("measure.rs")),sha256(include_bytes!("sampling.rs")),sha256(include_bytes!("audit.rs"))],
        "order":"initdb; init raw, install; per residentN (1 then 2): enroll, visit.1 derive 3 capture 3, visit.2 derive 5 capture 5, material, PKI, bind, prepare, inspect; freeze both; guarded A issue dispatch decide offered inbox list+ID stop; guarded B issue dispatch [visit.3 after Execute + child CPU], advanced stop; PG restart; B recover and empty inbox; A then B dispatch decide recover inspect; shutdown",
        "dynamic":"fresh SCRAM secrets and PKI; worker leaf DER, report ID, task/attempt, derived branch and recipient from verified preparation; endpoint from authenticated worker stdout; blobs by received digest",
        "env":"clear; HOME=DIR TMPDIR=DIR/tmp; guarded HOME=TMPDIR=DIR/work/N/worker; fixed socket login by role; guarded password via stdin; no inherited extra FD",
        "argv":{
            "owner":["reference-run init residentN life --frame-storage raw","reference-run step residentN life visit.K","emo-workspace-core derive residentN life one-pass REV","episode-memory capture residentN life delivery REV"],
            "publisher":["episode-memory material 5","report-coordinator prepare INPUTS","report-coordinator inspect ID","report-coordinator issue ID INPUTS","report-coordinator dispatch ID ADDRESS KEYS BLOBS","report-coordinator decide ID","report-coordinator recover ID"],
            "receiver":["episode-memory inbox","episode-memory inbox ID (A only)"],
            "worker":"worker-rpc guarded --listen 127.0.0.1:0 --port 56533 --database postgres --login workerN --socket DIR/s --inputs INPUTS --blobs BLOBS --keys DIR/work/N/keys/worker --model MODEL --llama-completion DECODER",
            "decoder":sampling::decoder_args("DECODER","/proc/WORKER/fd/FD","DIR/work/N/worker/TMP/prompt")
        },
        "authority":"owner provisions and captures; NOINHERIT, no membership; publisherN scoped delivery only, direct offer revoked; workerN my_binding; receiverN hears; actorN and speakerN unused",
        "judgement":"two eligible R3 proposals; A offered with decision ACK by original deadline and then heard once; B CPU brackets visit.3 and receive ACK precedes original deadline, then restart and recover at_receive.advanced; no duplicate effects",
        "max_checks":1,"per_life":{"profile":"one-pass","revision":5,"requests":1,"execute":1,"decoder":1,"proposed":1,"seed":42,"sim_end":68000,"wall_ns":WINDOW,"sentence":CLAIM},
        "limits":{"work_s":480,"finish_s":600,"external_s":900,"bytes":4096*MIB,"nonmodel":2048*MIB,"model":MODEL_BYTES,"cumulative_model":2*MODEL_BYTES,"concurrency":1,"sample_target_ms":10,"max_gap_ms":100}});
    if setup {
        p["order"] = json!(
            "initdb; init raw, install; per residentN (1 then 2): enroll, visit.1 derive 3 capture 3, visit.2 derive 5 capture 5, material, PKI, bind, prepare, inspect; freeze both; PG restart; inspect both unissued; shutdown"
        );
        p["max_checks"] = json!(4);
        p["limits"] = json!({"work_s":480,"finish_s":600,"external_s":1800,"bytes":2048*MIB,"model":0,"cumulative_model":0,"concurrency":0});
        p["per_life"] = json!({"profile":"one-pass","revision":5,"requests":0,"execute":0,"decoder":0,"proposed":0,"seed":42,"sim_end":68000,"wall_ns":WINDOW,"sentence":CLAIM});
        p["argv"] = json!({"owner":p["argv"]["owner"],"publisher":["episode-memory material 5","report-coordinator prepare INPUTS","report-coordinator inspect ID"]});
        p["judgement"] = json!(
            "two private unissued profiles at revision 5 before and after one normal PG restart"
        );
        p["dynamic"] = json!(
            "fresh SCRAM secrets and PKI; worker leaf DER, report ID, task/attempt, derived branch and recipient from verified preparation"
        );
    }
    p
}
pub fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|v| hex(v, 64))
}
fn clean_path(p: &Path) -> Result<()> {
    require!(
        p.is_absolute()
            && text(p)?.len() < 4096
            && text(p)?
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-+".contains(&b))
            && !text(p)?.contains("//")
            && !text(p)?.ends_with('/')
            && !text(p)?.split('/').any(|s| matches!(s, "." | "..")),
        "noncanonical path"
    );
    Ok(())
}
pub fn valid_dir(dir: &Path) -> Result<()> {
    clean_path(dir)?;
    require!(
        dir.parent() == Some(Path::new(ROOT))
            && dir.join("s/.s.PGSQL.56533").as_os_str().len() <= 107,
        "invalid trial or socket path"
    );
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub path: PathBuf,
    pub dev: u64,
    pub ino: u64,
    pub length: u64,
    uid: u32,
    mode: u32,
    changed: (i64, i64),
    pub sha256: String,
}
impl Object {
    fn stat(path: &Path) -> Result<Self> {
        clean_path(path)?;
        let m = path.symlink_metadata()?;
        require!(
            path.canonicalize()?.as_os_str() == path.as_os_str()
                && m.is_file()
                && m.len() > 0
                && m.len() <= 512 * MIB,
            "invalid registered object"
        );
        Ok(Self {
            path: path.to_owned(),
            dev: m.dev(),
            ino: m.ino(),
            length: m.len(),
            uid: m.uid(),
            mode: m.mode(),
            changed: (m.ctime(), m.ctime_nsec()),
            sha256: String::new(),
        })
    }
    pub fn read(path: &Path) -> Result<Self> {
        let mut v = Self::stat(path)?;
        let mut b = Vec::new();
        fs::File::open(path)?
            .take(v.length + 1)
            .read_to_end(&mut b)?;
        require!(
            v.length == b.len() as u64 && Self::stat(path)? == v,
            "registered object changed while reading"
        );
        v.sha256 = sha256(&b);
        Ok(v)
    }
    pub fn recheck(&self) -> Result<()> {
        let mut v = Self::stat(&self.path)?;
        v.sha256 = self.sha256.clone();
        require!(&v == self, "execution path replaced");
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub setup: bool,
    pub dir: PathBuf,
    dir_inode: u64,
    pub head: String,
    repo: PathBuf,
    release: PathBuf,
    pgbin: PathBuf,
    model: Option<PathBuf>,
    decoder: Option<PathBuf>,
    pub host: Host,
    pub objects: BTreeMap<String, Object>,
    rules: Value,
}
pub fn checkout_head(repo: &Path) -> Result<String> {
    require!(
        repo.canonicalize()?
            == Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(Path::parent)
                .ok_or("unresolved repository")?
                .canonicalize()?,
        "not the build checkout"
    );
    let p = repo.join(".git");
    let g = if p.is_dir() {
        p
    } else {
        let raw = fs::read_to_string(&p)?;
        repo.join(
            raw.trim_end()
                .strip_prefix("gitdir: ")
                .ok_or("unknown Git directory")?,
        )
    };
    let h = fs::read_to_string(g.join("HEAD"))?;
    let id = if let Some(name) = h.trim_end().strip_prefix("ref: ") {
        require!(
            name.starts_with("refs/heads/") && !name.contains(".."),
            "unsupported HEAD"
        );
        let common = if g.join("commondir").is_file() {
            g.join(fs::read_to_string(g.join("commondir"))?.trim_end())
        } else {
            g
        };
        if common.join(name).is_file() {
            fs::read_to_string(common.join(name))?
        } else {
            fs::read_to_string(common.join("packed-refs"))?
                .lines()
                .find_map(|l| {
                    l.split_once(' ')
                        .filter(|(_, r)| *r == name)
                        .map(|(v, _)| v.to_owned())
                })
                .ok_or("unresolved branch")?
        }
    } else {
        h
    };
    require!(hex(id.trim_end(), 40), "invalid checkout HEAD");
    Ok(id.trim_end().to_owned())
}
impl Plan {
    fn paths(&self) -> Result<BTreeMap<String, PathBuf>> {
        let mut map = BTreeMap::new();
        for name in BINS {
            map.insert(name.to_owned(), self.release.join(name));
        }
        for name in TOOLS {
            map.insert(name.to_owned(), Path::new(PG_REAL).join(name));
        }
        for p in assets().keys() {
            map.insert((*p).to_owned(), self.repo.join(p));
        }
        match (&self.model, &self.decoder, self.setup) {
            (Some(model), Some(decoder), false) => {
                map.insert("model".into(), model.clone());
                map.insert("decoder".into(), decoder.clone());
            }
            (None, None, true) => {}
            _ => return Err("wrong setup/measurement profile".into()),
        }
        Ok(map)
    }
    pub fn inventory(&mut self) -> Result<()> {
        require!(
            self.pgbin == Path::new(PG) && self.pgbin.canonicalize()? == Path::new(PG_REAL),
            "unregistered PG tools"
        );
        valid_dir(&self.dir)?;
        private_dir(&self.dir)?;
        self.dir_inode = self.dir.metadata()?.ino();
        self.host = Host::read()?;
        require!(
            self.dir.metadata()?.dev() == self.host.device,
            "trial off SSD"
        );
        require!(
            checkout_head(&self.repo)? == self.head,
            "HEAD differs from registered checkout"
        );
        let paths = self.paths()?;
        require!(
            env::current_exe()? == paths["examples/real-report"],
            "runner changed"
        );
        for (name, path) in paths {
            self.objects.insert(name, Object::read(&path)?);
        }
        self.check()
    }
    pub fn check(&self) -> Result<()> {
        delivery_pins()?;
        self.host.check()?;
        valid_dir(&self.dir)?;
        clean_path(&self.release)?;
        clean_path(&self.repo)?;
        require!(
            self.rules == policy(self.setup)
                && self.dir_inode != 0
                && self.pgbin == Path::new(PG)
                && self.release.starts_with(MOUNT)
                && self.release.ends_with("release")
                && hex(&self.head, 40),
            "plan mismatch"
        );
        let expected = assets();
        let paths = self.paths()?;
        require!(paths.len() == self.objects.len(), "inventory keys differ");
        let mut seen = BTreeSet::new();
        for (name, path) in paths {
            let o = self.objects.get(&name).ok_or("missing registered object")?;
            clean_path(&path)?;
            let pg = TOOLS.contains(&name.as_str());
            require!(
                o.path == path
                    && o.length > 0
                    && o.length <= 512 * MIB
                    && o.mode & 0o170000 == 0o100000
                    && o.mode & 0o6022 == 0
                    && digest(&o.sha256)
                    && seen.insert((o.dev, o.ino))
                    && o.uid == if pg { 0 } else { self.host.owner },
                "bad artifact identity, permissions or alias"
            );
            if let Some(want) = expected.get(name.as_str()) {
                require!(want == &o.sha256, "source asset differs from build");
            } else if name == "model" {
                require!(
                    o.length == MODEL_BYTES && o.sha256 == language_worker::MODEL_SHA256,
                    "model differs"
                );
            } else {
                require!(o.mode & 0o111 != 0, "non-executable artifact");
                if name == "decoder" {
                    require!(o.sha256 == DECODER, "decoder differs");
                }
                if !pg && name != "decoder" {
                    require!(o.dev == self.host.device, "CLI off SSD");
                }
            }
        }
        Ok(())
    }
    pub fn new(
        dir: PathBuf,
        repo: PathBuf,
        commit: &str,
        pg: &str,
        real: Option<(&str, &str)>,
    ) -> Result<Self> {
        let exe = env::current_exe()?;
        let release = exe
            .parent()
            .and_then(Path::parent)
            .ok_or("missing release path")?
            .to_owned();
        let mut p = Self {
            setup: real.is_none(),
            dir,
            dir_inode: 0,
            head: commit.into(),
            repo,
            release,
            pgbin: pg.into(),
            model: real.map(|(_, m)| m.into()),
            decoder: real.map(|(d, _)| d.into()),
            host: Host::read()?,
            objects: BTreeMap::new(),
            rules: policy(real.is_none()),
        };
        p.inventory()?;
        Ok(p)
    }
    pub fn path(&self, key: &str) -> Result<&Path> {
        Ok(&self.objects.get(key).ok_or("unregistered executable")?.path)
    }
}
