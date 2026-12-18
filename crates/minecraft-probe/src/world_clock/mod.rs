//! private-world-clock.v1. The gateway only shares the serialized owner
//! observations (own.rs). Nothing on this side is input to the player.
use crate::lifecycle_clock::{domain, millis};
use emo_minecraft_probe::hud::{ACTOR, hash};
use eyre::{Result, WrapErr, bail, ensure, eyre};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant},
};
mod audit;
mod console;
mod controls;
mod interruption;
#[path = "../use_route/machine.rs"]
mod machine;
mod native;
mod overlay;
mod own;
mod projection;
mod reception;
mod runtime;
mod save;
#[path = "../use_route/unique.rs"]
mod unique;
use machine::{Owned, Process, Sockets};
use own::{Stamp, elapsed as range};
const MAX: u64 = 16 * 1024 * 1024;
const SEED: i64 = 1798626643491924375;
const DIM: &str = "minecraft:overworld";
const SAFE: u64 = 9_007_199_254_740_991;
const CONTROL: &str = "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9";
const PLAN: &str = include_str!("../../fixture/world-clock-v1.md");
const LOCK: &str = "6aec4c6ab16e7243da337c1f2685c664dc235ce04b3d1300710f13d6f89949a9";

fn uid() -> u32 {
    unsafe { libc::geteuid() }
}
fn setting(key: &str) -> Result<PathBuf> {
    Ok(std::env::var(format!("EMO_CLOCK_{key}"))?.into())
}
fn uuid() -> String {
    azalea::account::Account::offline(ACTOR).uuid().to_string()
}
fn words() -> [i32; 4] {
    let uuid = azalea::account::Account::offline(ACTOR).uuid();
    std::array::from_fn(|i| {
        i32::from_be_bytes(uuid.as_bytes()[i * 4..i * 4 + 4].try_into().unwrap())
    })
}
fn mkdir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    machine::private(dir)
}
fn write_new(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() as u64 <= MAX, "oversized original");
    let mut f = File::create_new(path)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    Ok(())
}
fn append(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut f = File::options().create(true).append(true).open(path)?;
    writeln!(f, "{}", serde_json::to_string(value)?)?;
    ensure!(f.metadata()?.len() <= MAX, "journal limit");
    Ok(())
}
fn raw(path: &Path) -> Result<Vec<u8>> {
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_file() && m.nlink() == 1 && m.len() <= MAX,
        "invalid original {path:?}"
    );
    Ok(fs::read(path)?)
}
fn text(path: &Path) -> Result<String> {
    Ok(String::from_utf8(raw(path)?)?)
}
fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(unique::decode(&raw(path)?)?)
}
fn same(path: &Path, value: &impl Serialize) -> Result<()> {
    ensure!(
        raw(path)? == serde_json::to_vec(value)?,
        "original mismatch {path:?}"
    );
    Ok(())
}
fn rows<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let data = text(path)?;
    ensure!(data.ends_with('\n'), "truncated original {path:?}");
    data.lines()
        .map(|s| Ok(unique::decode(s.as_bytes())?))
        .collect()
}
fn digest(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    ensure!(f.metadata()?.is_file(), "regular file required");
    let mut h = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
fn sha(value: &impl Serialize) -> Result<String> {
    Ok(hash(&serde_json::to_vec(value)?))
}
fn probe_path() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("emo-minecraft-probe"))
}

fn description() -> Result<Value> {
    ensure!(
        hash(include_bytes!("../../Cargo.lock")) == LOCK,
        "probe lock changed"
    );
    Ok(json!({
    "contract":"private-world-clock.v1","mode":"REFERENCE_ONLY","actor":ACTOR,"uuid":uuid(),"protocol":777,"java":"26.3",
    "azalea":"d9735f79bb9837503eb4e72af2090d8c1ed2aee7","pumpkin":"78a398a077bf4dbc74e42f718a9b042478a47a65","control":CONTROL,
    "plan":hash(PLAN.as_bytes()),"config":hash(runtime::config(25579)?.as_bytes()),"probe_lock":LOCK,
    "player":hash(include_bytes!("player.rs")),"hooks":hash(include_bytes!("overlay/hooks.rs")),
    "receipt_rules":hash(include_bytes!("own.rs")),"receipt_journal":hash(include_bytes!("recording.rs")),
    "setter":"scheduled_overworld","clock":"CLOCK_MONOTONIC ms","source":"ECS decoded receipts",
    "cuts":2,"actions":0,"tick_limit":8192,"packet_limit":4096,"datagram_bytes":4096,"original_bytes":MAX
    }))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Plan {
    case: String,
    port: u16,
    world: String,
    branch: String,
    boot: String,
    run: String,
    source: String,
    embodiment_epoch: u64,
}
impl Plan {
    fn new(id: &str, case: &str, port: u16) -> Self {
        let shared = if case == "C" { "control" } else { "life" };
        Self {
            case: case.into(),
            port,
            world: format!("world.{shared}.{id}"),
            branch: format!("branch.{shared}.{id}"),
            boot: format!("boot.{case}.{id}"),
            run: format!("run.{case}.{id}"),
            source: format!("ecs.{case}.{id}"),
            embodiment_epoch: if case == "B" { 2 } else { 1 },
        }
    }
    fn restore(&self) -> bool {
        self.case == "B"
    }
    fn measured(&self) -> bool {
        self.case != "C"
    }
    fn cwd(&self, root: &Path) -> PathBuf {
        root.join(if self.measured() { "life" } else { "control" })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    id: String,
    description: Value,
    owner: Process,
    probe: String,
    contracts: String,
    domain: String,
    at: Stamp,
    plans: [Plan; 3],
}
fn register(root: &Path, id: &str, a: u16, c: u16) -> Result<Registration> {
    let reg = Registration {
        id: id.into(),
        description: description()?,
        owner: Process::read(std::process::id())?,
        probe: digest(&probe_path()?)?,
        contracts: digest(&setting("CONTRACTS")?)?,
        domain: domain()?,
        at: Stamp::now()?,
        plans: [
            Plan::new(id, "A", a),
            Plan::new(id, "B", a),
            Plan::new(id, "C", c),
        ],
    };
    write_new(&root.join("registration.json"), &reg)?;
    Ok(reg)
}
impl Registration {
    fn verify(&self, root: &Path) -> Result<()> {
        ensure!(
            self.id.len() == 32
                && self.id.bytes().all(|c| c.is_ascii_hexdigit())
                && root.file_name() == Some(std::ffi::OsStr::new(&format!("clock-{}", self.id)))
                && self.description == description()?
                && self.owner.uid == uid()
                && self.owner.exe == digest(&std::env::current_exe()?)?
                && self.probe == digest(&probe_path()?)?
                && self.contracts == digest(&setting("CONTRACTS")?)?
                && self.domain.len() == 64,
            "registration or launch images"
        );
        let a = self.plans[0].port;
        let c = self.plans[2].port;
        ensure!(
            a > 0
                && c > 0
                && a != c
                && self.plans
                    == [
                        Plan::new(&self.id, "A", a),
                        Plan::new(&self.id, "B", a),
                        Plan::new(&self.id, "C", c)
                    ],
            "plan identity"
        );
        Ok(())
    }
}

fn base() -> Result<PathBuf> {
    let path = setting("ROOT")?;
    machine::private(&path)?;
    let parent = path.parent().ok_or_else(|| eyre!("SSD parent"))?;
    machine::private(parent)?;
    let mount = parent.parent().ok_or_else(|| eyre!("SSD mount"))?;
    let target = setting("BUILD")?;
    ensure!(
        path.file_name().is_some_and(|s| s == "trials-world-clock")
            && path.as_os_str() == path.canonicalize()?.as_os_str()
            && path.metadata()?.mode() & 0o777 == 0o700
            && path.metadata()?.dev() == mount.metadata()?.dev()
            && mount.parent().is_some_and(|p| p
                .metadata()
                .is_ok_and(|m| m.dev() != path.metadata().map_or(0, |s| s.dev())))
            && target == parent.join("cargo-pumpkin-clock")
            && !path.ancestors().any(|d| d.join(".git").exists()),
        "dedicated SSD directories required"
    );
    Ok(path)
}
fn reserve(path: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: NUL-terminated path and caller-provided output structure.
    ensure!(
        unsafe { libc::statvfs(c.as_ptr(), stat.as_mut_ptr()) } == 0,
        "SSD space unknown"
    );
    let s = unsafe { stat.assume_init() };
    ensure!(
        s.f_bavail.saturating_mul(s.f_frsize) >= 32 << 30,
        "SSD reserve"
    );
    Ok(())
}
fn logs(root: &Path) -> Result<Value> {
    let mut status = vec![];
    for name in ["A", "B", "C"] {
        let dir = root.join(name);
        let reaped = dir.join("reaped.jsonl");
        let reap = interruption::bounded_log(&reaped);
        let completed = dir.join("confirmed.json").try_exists()?;
        let status_code = if completed {
            "closed"
        } else if dir.exists() {
            "cut_short"
        } else {
            "not_run"
        };
        let end = dir.join("observer.jsonl");
        let through = if end.exists() {
            text(&end)
                .ok()
                .and_then(|s| {
                    s.lines()
                        .next_back()
                        .and_then(|line| unique::decode::<native::Datagram>(line.as_bytes()).ok())
                })
                .and_then(|d| unique::decode::<native::Frame>(d.body.as_bytes()).ok())
                .map(|f| f.through)
        } else {
            None
        };
        status.push(
            json!({"case":name,"status":status_code,"last_reported_event":through,"reaped":reap}),
        );
    }
    Ok(json!(status))
}
fn copies(root: &Path, r: &Registration, length: usize) -> Result<Vec<audit::Capture>> {
    r.plans[..length]
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let case = audit::load(root, p, i > 0 || length == 1)?;
            if i + 1 < length {
                same(&root.join(&p.case).join("confirmed.json"), &sha(&case)?)?;
            }
            Ok(case)
        })
        .collect()
}
fn verify_build(root: &Path, build: &Value) -> Result<()> {
    ensure!(
        build["upstream"] == json!(setting("UPSTREAM")?)
            && build["control"] == json!(setting("CONTROL")?)
            && build["target"] == json!(setting("BUILD")?),
        "build input paths"
    );
    overlay::verify(root, build)
}
fn verified(
    root: &Path,
    r: &Registration,
    build: &Value,
    cases: &[audit::Capture],
    issue: bool,
) -> Result<Value> {
    let outcome = audit::reconstruct(r, build, cases)?;
    if cases.len() >= 2 {
        projection::validate(root, &outcome.records, &r.contracts, issue)?;
        let records = ["A1", "A2", "gap", "B1", "B2"]
            .map(|n| read::<Value>(&root.join(format!("records/{n}.json"))))
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        audit::compare(&outcome, &records)?;
    }
    let controls = if cases.len() == 3 {
        json!({"scope":"rehashed_physical_copies","rejected": controls::refusals(r, build, cases, &outcome.records)?})
    } else {
        Value::Null
    };
    Ok(json!({"evidence":outcome.report,"records":outcome.records,"controls":controls}))
}
fn series(plans: &[Plan; 3], mut one: impl FnMut(usize, &Plan) -> Result<()>) -> Result<()> {
    for (i, p) in plans.iter().enumerate() {
        one(i, p)?;
    }
    Ok(())
}
fn physical(root: &Path, r: &Registration, a: TcpListener, c: TcpListener) -> Result<Value> {
    interruption::stage(root, "build")?;
    r.verify(root)?;
    let build = overlay::build(root)?;
    write_new(&root.join("build.json"), &build)?;
    let mut ports = [Some(a), None, Some(c)];
    let mut prior = None;
    let mut report = None;
    series(&r.plans, |i, plan| {
        interruption::stage(root, &plan.case)?;
        reserve(root)?;
        let port = match ports[i].take() {
            Some(p) => p,
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, plan.port))?,
        };
        eprintln!("world-clock {} starting {}", r.id, plan.case);
        runtime::launch(
            root,
            r,
            &build,
            plan,
            port,
            if plan.restore() { prior.as_ref() } else { None },
        )
        .wrap_err_with(|| format!("boot {}", plan.case))?;
        interruption::stage(root, &format!("verify_{}", plan.case))?;
        interruption::stages(root, r, i)?;
        let cases = copies(root, r, i + 1)?;
        report = Some(verified(root, r, &build, &cases, i == 1)?);
        let confirmation = sha(&cases[i])?;
        write_new(&root.join(&plan.case).join("confirmed.json"), &confirmation)?;
        if i == 0 {
            prior = Some(cases[i].save.clone());
        }
        eprintln!("world-clock {} verified {}", r.id, plan.case);
        Ok(())
    })?;
    report.ok_or_else(|| eyre!("no physical evidence"))
}
fn run() -> Result<Value> {
    let base = base()?;
    reserve(&base)?;
    for key in [
        "DATABASE_URL",
        "EMO_DATABASE_URL",
        "EMO_TEST_DATABASE_URL",
        "EMO_BODY_DATABASE_URL",
    ] {
        ensure!(
            std::env::var_os(key).is_none(),
            "unexpected database environment"
        );
    }
    let id = fs::read_to_string("/proc/sys/kernel/random/uuid")?
        .trim()
        .replace('-', "");
    let root = base.join(format!("clock-{id}"));
    let a = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let c = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    mkdir(&root)?;
    eprintln!("world-clock registration {}", root.display());
    let r = register(&root, &id, a.local_addr()?.port(), c.local_addr()?.port())?;
    let result = physical(&root, &r, a, c);
    let reason = if let Err(e) = &result {
        if !root.join("first-fault.json").try_exists()? {
            interruption::save(&root, e)?;
        }
        let count = r
            .plans
            .iter()
            .take_while(|p| root.join(&p.case).join("confirmed.json").exists())
            .count();
        interruption::report(&root, &r, count)
    } else {
        Value::Null
    };
    let status =
        json!({"ok":result.is_ok(),"reason":reason,"progress":logs(&root)?,"outcome":result.ok()});
    preserve(&root, &status)
}
fn preserve(root: &Path, status: &Value) -> Result<Value> {
    write_new(&root.join("result.json"), &status)?;
    let digest = sha(&save::tree(root)?)?;
    let saved = root.with_extension("sha256");
    let mut f = File::create_new(&saved)?;
    writeln!(f, "{digest}")?;
    f.sync_all()?;
    Ok(json!({"ok":status["ok"],"run":root,"saved":saved,"digest":digest,"result":status}))
}
fn replay(root: &Path, external: &str) -> Result<Value> {
    ensure!(
        root.parent() == Some(base()?.as_path())
            && root.as_os_str() == root.canonicalize()?.as_os_str(),
        "wrong archive"
    );
    machine::private(root)?;
    ensure!(
        external.len() == 64 && sha(&save::tree(root)?)? == external,
        "independent archive digest"
    );
    let r: Registration = read(&root.join("registration.json"))?;
    r.verify(root)?;
    reconstruct(root, &r, external)
}
fn reconstruct(root: &Path, r: &Registration, external: &str) -> Result<Value> {
    let original: Value = read(&root.join("result.json"))?;
    let progress = logs(root)?;
    let count = progress
        .as_array()
        .ok_or_else(|| eyre!("progress"))?
        .iter()
        .take_while(|p| p["status"] == "closed")
        .count();
    let outcome = if count == 3 {
        interruption::stages(root, r, count)?;
        ensure!(
            !root.join("first-fault.json").try_exists()?,
            "completed with fault"
        );
        let build = read(&root.join("build.json"))?;
        verify_build(root, &build)?;
        let cases = copies(root, r, count)?;
        for c in &cases {
            same(
                &root.join(&c.boot.plan.case).join("confirmed.json"),
                &sha(c)?,
            )?;
        }
        verified(root, r, &build, &cases, false)?
    } else {
        if root.join("build.json").try_exists()? {
            verify_build(root, &read(&root.join("build.json"))?)?;
        }
        Value::Null
    };
    let expected = json!({"ok":count==3,"progress":progress,"reason":if count==3{Value::Null}else{interruption::report(root,r,count)},"outcome":outcome});
    ensure!(expected == original, "result differs from primary evidence");
    Ok(json!({"ok":expected["ok"],"run":root,"digest":external,"result":expected}))
}
pub fn command(args: Vec<String>) -> Result<Value> {
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["run"] => run(),
        ["read", root, external] => replay(Path::new(root), external),
        ["controls"] => controls::synthetic(false),
        ["schema-controls"] => controls::synthetic(true),
        _ => bail!("world-clock run | read RUN SAVED_DIGEST | controls | schema-controls"),
    }
}
