//! Fixed artifacts. The approved release contains the scripts, schema and
//! exact interpreter governing the order of all dynamic observations.
use super::*;
use system::{Host, MOUNT, PG, ROOT, private_dir};
const PG_REAL: &str = "/nix/store/h9l8gjf4qp5rz73f973d0zjqi10wm5dj-postgresql-17.12/bin";
const DECODER: &str = "sha256:b1d24dcab32f1e1fcdf4f76b74c12554d98d942f95041f5e7bb2dba8a99f3fb0";
pub const BASE: &str = "8134341757cbe100506f4840e72fb55a4992db6a";
const BINS: [&str; 7] = [
    "reference-run",
    "emo-workspace-core",
    "episode-memory",
    "worker-rpc",
    "report-coordinator",
    "examples/lab-pki",
    "examples/real-series",
];
const TOOLS: [&str; 4] = ["postgres", "psql", "initdb", ".initdb-wrapped"];

fn assets() -> BTreeMap<&'static str, String> {
    macro_rules! list{
        ($($p:literal),*$(,)?)=>{BTreeMap::from([$(($p,sha256(include_bytes!(concat!("../../../../",$p))))),*])}
    }
    list!(
        "Cargo.lock",
        "Cargo.toml",
        "crates/body-life/Cargo.toml",
        "crates/contracts/Cargo.toml",
        "crates/episode-memory/Cargo.toml",
        "crates/episode-memory/sql/enroll.sql",
        "crates/episode-memory/sql/install.sql",
        "crates/episode-memory/sql/observer_history.sql",
        "crates/episode-memory/sql/recall_v2.sql",
        "crates/language-worker/Cargo.toml",
        "crates/observer/annotation/install.sql",
        "crates/online-head/Cargo.toml",
        "crates/persistence/Cargo.toml",
        "crates/persistence/migrations/0001_state_store.sql",
        "crates/persistence/migrations/0002_enqueue_admission.sql",
        "crates/post-reflection/sql/install.sql",
        "crates/reference-run/Cargo.toml",
        "crates/report-coordinator/Cargo.lock",
        "crates/report-coordinator/Cargo.toml",
        "crates/report-coordinator/SERIES.md",
        "crates/report-coordinator/examples/real-report.rs",
        "crates/report-coordinator/examples/real_report/audit.rs",
        "crates/report-coordinator/examples/real_report/db.rs",
        "crates/report-coordinator/examples/real_report/inventory.rs",
        "crates/report-coordinator/examples/real_report/ledger.rs",
        "crates/report-coordinator/examples/real_report/life.rs",
        "crates/report-coordinator/examples/real_report/measure.rs",
        "crates/report-coordinator/examples/real_report/runner.rs",
        "crates/report-coordinator/examples/real_report/sampling.rs",
        "crates/report-coordinator/examples/real_report/source.rs",
        "crates/report-coordinator/examples/real_report/system.rs",
        "crates/report-coordinator/sql/enroll.sql",
        "crates/report-coordinator/sql/install.sql",
        "crates/report-coordinator/sql/series/authority.sql",
        "crates/report-coordinator/sql/series/enroll.sql",
        "crates/report-coordinator/sql/series/install.sql",
        "crates/report-coordinator/sql/series/journal.sql",
        "crates/report-coordinator/sql/series/life.sql",
        "crates/report-coordinator/sql/series/reception.sql",
        "crates/report-coordinator/sql/series/selection.sql",
        "crates/report-coordinator/sql/series/slot.sql",
        "crates/report-coordinator/src/clock.rs",
        "crates/report-coordinator/src/contract.rs",
        "crates/report-coordinator/src/journal.rs",
        "crates/report-coordinator/src/journal/body.rs",
        "crates/report-coordinator/src/journal/policy.rs",
        "crates/report-coordinator/src/lib.rs",
        "crates/report-coordinator/src/main.rs",
        "crates/report-coordinator/src/pg17/lab.rs",
        "crates/report-coordinator/src/pg17/lab/series/controls.rs",
        "crates/report-coordinator/src/pg17/lab/series/delivery.rs",
        "crates/report-coordinator/src/pg17/lab/series/evidence.rs",
        "crates/report-coordinator/src/pg17/lab/series/memory.rs",
        "crates/report-coordinator/src/pg17/lab/series/mod.rs",
        "crates/report-coordinator/src/pg17/lab/series/setup.rs",
        "crates/report-coordinator/src/series/mod.rs",
        "crates/report-coordinator/src/series/outbound.rs",
        "crates/report-coordinator/src/series/retirement.rs",
        "crates/report-coordinator/src/series/tests.rs",
        "crates/value-formation/Cargo.toml",
        "crates/worker-rpc/Cargo.toml",
        "crates/worker-rpc/sql/enroll.sql",
        "crates/worker-rpc/sql/guard.sql",
        "crates/worker-rpc/sql/install.sql",
        "crates/workspace-core/Cargo.toml",
        "docs/05_contracts.schema.json",
        "docs/06_reference_config.json",
        "docs/06_reference_config.schema.json",
        "docs/08_core_payloads.schema.json",
        "docs/14_rpc_contract.proto",
        "docs/SHA256SUMS.txt",
        "rust-toolchain.toml",
        "crates/report-coordinator/examples/real_report/tests.rs",
        "crates/report-coordinator/REAL_REPORT.md",
        "crates/worker-rpc/examples/lab-pki.rs",
        "crates/worker-rpc/tests/support/pki.rs",
        "crates/report-coordinator/examples/real-series.rs",
        "crates/report-coordinator/examples/real_series/inventory.rs",
        "crates/report-coordinator/examples/real_series/db.rs",
        "crates/report-coordinator/examples/real_series/source.rs",
        "crates/report-coordinator/examples/real_series/life.rs",
        "crates/report-coordinator/examples/real_series/audit.rs",
        "crates/report-coordinator/examples/real_series/measure.rs",
        "crates/report-coordinator/examples/real_series/slot.rs",
        "crates/report-coordinator/examples/real_series/records.rs",
        "crates/report-coordinator/examples/real_series/tests.rs",
        "crates/report-coordinator/REAL_SERIES.md"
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
pub fn policy(setup: bool) -> Value {
    // Include the exact procedure for all effective argv, authority,
    // verification and failure paths in addition to this readable index.
    let mut rules = json!({
        "contract":"reference-report-series-trial/1","design":"emotion-ai-2026-12-08-v2","schema_version":2,
        "decision":"D-T10f-01","decision_sha256":"f33c492e8f924039a47ce5976618ea4c53065f9cd9e9820436f40b08fe3a2c94",
        "availability_sha256":"8e961e2ec5a23563062249a0b41b5f15f375a97e81a093abcce8c8ed55c41f01",
        "profile":if setup{"unconsumed-setup"}else{"F10series"},
        "mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","C08":"NOT_RUN","C17":"NOT_RUN",
        "subjective_experience_verdict":"not_determined","baseline":BASE,"sources":assets(),
        "toolchain":"1.100.1 locked offline release","pg":"17.12 raw Unix SCRAM synchronous postgres 56533 D/s",
        "agent":if setup{"seriescheck+sha256(absolute UTF8 D)[0..12]"}else{"seriesreal1"},
        "branch":"life","run":"delivery","number":1,"visits":[1,2,3],"derive":[3,5,7],
        "publication":"per REV: derive+capture, material, new PKI+worker, two enrolls, prepare, inspect, check, freeze",
        "authority":"report_owner initializes, provisions and captures; publisher1 series only; no direct offer/accept_record; receiver1 hears; actor1 history/read; workerREV my_binding; speaker1 unused",
        "dynamic":"independent SCRAM and PKI, worker DER and coordinator PEM identities; task/attempt, episode, branch, recipient and ID by checked original frames and claims; D/work/REV; guarded endpoint via authenticated worker; blob name by received digest",
        "env":"clear; HOME=D TMPDIR=D/tmp; guarded HOME=TMPDIR=W/worker; CLI EMO_DATABASE_URL by role; guarded password stdin; initdb password file; psql PGPASSWORD; private descriptors",
        "argv":{
            "owner":["reference-run init AGENT life --frame-storage raw","reference-run step AGENT life visit.K","emo-workspace-core derive AGENT life one-pass REV","episode-memory capture AGENT life delivery REV"],
            "publisher1":["episode-memory material REV","report-coordinator series REV prepare INPUTS","report-coordinator series REV issue ID INPUTS","report-coordinator series REV inspect|retire|recover ID"],
            "actor1":["episode-memory history 6|7"],"receiver1":["episode-memory inbox"]},
        "edition":{"profile":"one-pass","revisions":[3,5],"requests":1,"seed":42,"sim_end":[38000,68000],"wall_ns":WINDOW,"sentence":CLAIM},
        "termination":"stop at first failure; preserve incomplete and pending, no retry, release, replay or advancement for repair; clean identified children; exact terminal inventory, capacity and no orphans",
        "common_limits":{"work_s":480,"finish_s":600,"proof_max":512,"file_bytes":MAX_FILE,"proof_bytes_exclusive":512*MIB,"stream_max":8*MIB,"space_samples":[1,1200],"space_gap_ms":3000,"terminal_gap_ms":20000},
        "counts":measure::expected(setup)
    });
    if setup {
        rules["order"] = json!([
            "visit1 P3",
            "issue3",
            "visit2 recover3 inspect3",
            "close3 retire3",
            "P5",
            "issue5",
            "visit3 recover5 inspect5",
            "close5",
            "PG restart",
            "inspect3 inspect5 retire3",
            "retire5",
            "derive7 capture7",
            "capture5",
            "inbox history6 history7 capture5 history7 inspect3 retire3 inspect5 retire5"
        ]);
        rules["conditions"] = json!(
            "two unconsumed advanced decisions, never_consumed after closure, no worker, model, proposals or receptions, 6 transactions, histories 4 6 6"
        );
        rules["limits"] = json!({"checks":4,"external_s":1800,"bytes":2048*MIB,"work_mib":1536,"final_mib":1984,"model":0,"concurrency":0});
    } else {
        rules["order"] = json!([
            "visit1 P3",
            "O3",
            "inbox",
            "retire3",
            "visit2 P5",
            "O5",
            "inbox",
            "hear3 inspect3 inspect5 retire3",
            "before restart",
            "PG restart",
            "inspect3 inspect5 retire3 inbox hear3",
            "retire5",
            "hear5",
            "visit3 derive7 capture7 history7",
            "capture5",
            "history6 history7 read3 read5 capture5 history7",
            "hear3 hear5 replay3 replay5"
        ]);
        rules["O"] = json!(
            "guard issue dispatch decide offered stop close inspect; replay dispatch decide recover inspect retire only after confirmed completion"
        );
        rules["conditions"] = json!(
            "two separate eligible approved proposals with observed CPU, no advancement, decision ACK strictly before original deadline per edition; completed_proposal after closure; 10 transactions; heard at 5, first available at 7, histories 6 4 8 8"
        );
        rules["argv"]["publisher1"].as_array_mut().unwrap().extend([
            json!("report-coordinator series REV dispatch ID ADDRESS W/keys/coordinator W/blobs"),
            json!("report-coordinator series REV decide ID"),
        ]);
        rules["argv"]["actor1"] = json!(["episode-memory history 6|7", "episode-memory read EP 7"]);
        rules["argv"]["receiver1"] = json!(["episode-memory inbox", "episode-memory inbox ID"]);
        rules["argv"]["worker"] = json!(
            "worker-rpc guarded --listen 127.0.0.1:0 --port 56533 --database postgres --login workerREV --socket D/s --inputs W/inputs --blobs W/blobs --keys W/keys/worker --model Q --llama-completion L"
        );
        rules["argv"]["decoder"] = json!(sampling::decoder_args(
            "L",
            "/proc/WORKER/fd/FD",
            "W/worker/TMP/prompt"
        ));
        rules["limits"] = json!({"checks":1,"external_s":900,"bytes":4096*MIB,"nonmodel":2048*MIB,"model":MODEL_BYTES,"cumulative_model":2*MODEL_BYTES,"concurrency":1,"samples":[2,1100],"sample_target_ms":10,"max_gap_ms":100});
    }
    rules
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
            && dir.file_name().is_some_and(|n| (1..=12).contains(&n.len()))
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
pub fn detached(copy: &Path, original: &Path, identity: (u64, u64)) -> Result<()> {
    let m = copy.symlink_metadata()?;
    require!(
        !copy.starts_with(original)
            && !original.starts_with(copy)
            && (m.dev(), m.ino()) != identity,
        "require detached verification"
    );
    Ok(())
}
impl Plan {
    pub fn detached(&self, copy: &Path) -> Result<()> {
        detached(copy, &self.dir, (self.host.device, self.dir_inode))
    }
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
        if !self.setup {
            require!(
                self.head != BASE,
                "old baseline is not an adopted trial build"
            );
        }
        let paths = self.paths()?;
        require!(
            env::current_exe()? == paths["examples/real-series"],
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
            valid_policy(self.setup, &self.rules)
                && self.dir_inode != 0
                && self.pgbin == Path::new(PG)
                && self.release.starts_with(MOUNT)
                && self.release.ends_with("release")
                && hex(&self.head, 40),
            "plan mismatch"
        );
        let expected = assets();
        if !self.setup {
            require!(
                self.head != BASE,
                "old baseline is not an adopted trial build"
            );
        }
        let paths = self.paths()?;
        require!(paths.len() == self.objects.len(), "inventory keys differ");
        let mut seen = BTreeSet::new();
        for (name, path) in paths {
            let o = self.objects.get(&name).ok_or("missing registered object")?;
            clean_path(&path)?;
            let pg = TOOLS.contains(&name.as_str());
            require!(
                o.path == path
                    && !path.starts_with(&self.dir)
                    && o.dev != 0
                    && o.ino != 0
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
                    require!(
                        o.sha256 == DECODER
                            && o.length == 15704
                            && o.mode & 0o7777 == 0o500
                            && path.file_name().is_some_and(|s| s == "llama-completion"),
                        "decoder differs"
                    );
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
pub fn valid_policy(setup: bool, record: &Value) -> bool {
    record == &policy(setup)
}
