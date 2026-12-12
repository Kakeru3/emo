use eyre::{Result, WrapErr, bail, ensure, eyre};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
mod archive;
mod clock;
mod core;
mod database;
mod projection;
mod protocol;
mod run;
mod verify;

const PLAN: &str = include_str!("../../fixture/planned-pause-v1.md");
const INPUT: &str = include_str!("../../fixture/pumpkin.toml");
const PUMPKIN: &str = "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9";
const ACTOR: &str = "HomeResident";
const CLOSED: &str = "{\"finished\":\"_home-audit-read\"}\n";
fn uuid() -> String {
    azalea::account::Account::offline(ACTOR).uuid().to_string()
}
fn words() -> [i32; 4] {
    let u = azalea::account::Account::offline(ACTOR).uuid();
    std::array::from_fn(|i| i32::from_be_bytes(u.as_bytes()[i * 4..i * 4 + 4].try_into().unwrap()))
}
fn random() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/uuid")?
        .trim()
        .replace('-', ""))
}
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(&mut out, "{b:02x}").unwrap();
    }
    out
}
fn sha(data: impl AsRef<[u8]>) -> String {
    hex(&Sha256::digest(data))
}
fn digest(path: impl AsRef<Path>) -> Result<String> {
    let mut file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "not regular");
    let mut state = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        state.update(&buf[..n]);
    }
    Ok(hex(&state.finalize()))
}
fn save(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> Result<()> {
    let mut f = File::create_new(path)?;
    f.write_all(data.as_ref())?;
    f.sync_all()?;
    Ok(())
}
fn canonical<T: Serialize>(data: &T) -> Result<String> {
    Ok(serde_json::to_string(data)?)
}
fn load<T: DeserializeOwned + Serialize>(path: impl AsRef<Path>) -> Result<T> {
    let text = fs::read_to_string(path)?;
    let v = serde_json::from_str(&text)?;
    ensure!(canonical(&v)? == text, "noncanonical archive");
    Ok(v)
}
fn env(key: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var(format!("EMO_C12_{key}"))?).canonicalize()?)
}
fn probe() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("emo-minecraft-probe"))
}
fn number(v: &Value) -> Result<u64> {
    v.as_u64().ok_or_else(|| eyre!("missing unsigned integer"))
}
fn string(v: &Value) -> Result<&str> {
    v.as_str().ok_or_else(|| eyre!("missing string"))
}
fn list(v: &Value) -> Result<&[Value]> {
    v.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| eyre!("missing array"))
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Identity {
    branch: String,
    world: String,
    boot: String,
    runs: [String; 2],
}
impl Identity {
    fn scope(&self) -> persistence::Scope<'_> {
        persistence::Scope {
            agent_id: ACTOR,
            branch_id: &self.branch,
        }
    }
    fn validate(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        for id in [
            &self.branch,
            &self.world,
            &self.boot,
            &self.runs[0],
            &self.runs[1],
        ] {
            ensure!(
                id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && seen.insert(id),
                "ambiguous generation"
            )
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Registration {
    id: Identity,
    port: u16,
    role: String,
    host_boot: String,
    time_namespace: String,
    commands: Vec<protocol::Step>,
    artifacts: Value,
}
impl Registration {
    fn check(&self) -> Result<()> {
        self.id.validate()?;
        ensure!(
            self.port > 0
                && matches!(self.role.as_str(), "development" | "integration")
                && self.host_boot.len() == 36
                && self.time_namespace.starts_with("time:[")
                && self.commands == protocol::plan(self)
                && self.artifacts == artifacts(self.port)?,
            "registration mismatch"
        );
        Ok(())
    }
    fn config(&self) -> String {
        config(self.port)
    }
}
fn config(port: u16) -> String {
    INPUT.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
}
fn artifacts(port: u16) -> Result<Value> {
    let pg = env("PG_BIN")?;
    let pumpkin = digest(env("PUMPKIN")?)?;
    let wrapped = pg.join(".initdb-wrapped");
    ensure!(pumpkin == PUMPKIN, "unexpected Pumpkin");
    Ok(json!({
    "design":"D-T10q-01","design_sha256":"fbed6a5bcf2a1c3a96423918d1fe1ce04823232acdec7a426dbdebf8e838cd47",
    "protocol":"planned-pause-reference.v1","trials":1,"connections":2,"account":ACTOR,"offline_uuid":uuid(),
    "limits_ms":{"world":180000,"player":55000,"load":15000,"settle":1250,"absence":2000,"cycle":100},
    "seed":"1798626643491924375","pumpkin":pumpkin,"azalea":"d9735f79bb9837503eb4e72af2090d8c1ed2aee7","probe":digest(probe()?)?,
    "operator_core":digest("/proc/self/exe")?,"contracts":digest(env("CONTRACTS")?)?,"initdb":digest(pg.join("initdb"))?,"initdb_wrapped":wrapped.exists().then(||digest(&wrapped)).transpose()?,"postgres":digest(pg.join("postgres"))?,
    "fixture":sha(INPUT),"expanded":sha(config(port)),"plan":sha(PLAN),"projection":projection::policy()
    }))
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Stamp {
    mono_us: u64,
    utc_us: i64,
}
fn now() -> Result<Stamp> {
    let mut ts = std::mem::MaybeUninit::uninit();
    // CLOCK_MONOTONIC in one Linux boot and time namespace, like the ordinary child.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, ts.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let ts = unsafe { ts.assume_init() };
    Ok(Stamp {
        mono_us: ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000,
        utc_us: SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_micros()
            .try_into()?,
    })
}
impl Stamp {
    fn since(self, prev: Self) -> Result<u64> {
        let elapsed = self
            .mono_us
            .checked_sub(prev.mono_us)
            .ok_or_else(|| eyre!("reversed chronology"))?;
        ensure!(
            self.utc_us >= prev.utc_us
                && self.utc_us.abs_diff(prev.utc_us).abs_diff(elapsed) < 50_000,
            "inconsistent host clocks"
        );
        Ok(elapsed)
    }
    fn utc(self) -> Result<String> {
        Ok(chrono::DateTime::from_timestamp_micros(self.utc_us)
            .ok_or_else(|| eyre!("invalid reception UTC"))?
            .to_rfc3339_opts(chrono::SecondsFormat::Micros, true))
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Process {
    pid: u32,
    start_ticks: u64,
}
impl Process {
    fn read(pid: u32) -> Result<Self> {
        let s = fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let start_ticks = s
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split_whitespace().nth(19))
            .ok_or_else(|| eyre!("process identity unavailable"))?
            .parse()?;
        Ok(Self { pid, start_ticks })
    }
}

// Always reap the exact child we spawned, including failures. No reconnect loop.
struct Owned(Child);
impl Owned {
    fn launch(cmd: &mut Command) -> Result<Self> {
        let parent = std::process::id() as libc::pid_t;
        // Only async-signal-safe calls between fork and exec on Linux.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                }
                Ok(())
            });
        }
        Ok(Self(cmd.spawn()?))
    }
    fn alive(&mut self) -> Result<()> {
        ensure!(
            self.0.try_wait()?.is_none(),
            "child {} unexpectedly exited",
            self.0.id()
        );
        Ok(())
    }
    fn line(&mut self, text: &str) -> Result<()> {
        self.alive()?;
        let stdin = self
            .0
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("missing stdin"))?;
        writeln!(stdin, "{text}")?;
        stdin.flush()?;
        Ok(())
    }
    fn wait(&mut self, until: u64) -> Result<()> {
        loop {
            if let Some(status) = self.0.try_wait()? {
                ensure!(status.success(), "child {} {status}", self.0.id());
                return Ok(());
            }
            ensure!(now()?.mono_us < until, "child exit timeout");
            sleep(Duration::from_millis(10))
        }
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}
pub(super) fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["_core"] => core::serve(),
        ["acquire", role @ ("development" | "integration")] => run::acquire(role),
        ["read", root, pin] => verify::cold(Path::new(root), pin),
        _ => bail!(
            "usage: planned-pause acquire development|integration OR planned-pause read ROOT EXTERNAL_SHA256"
        ),
    }
}
