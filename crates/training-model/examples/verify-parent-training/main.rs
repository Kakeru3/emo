//! Same-binary serial software verification. All data and external receipts
//! live in a fresh private TMPDIR child, retained even after failure.
mod independent;
mod negative;

use emo_training_model::resident::parent_training::{Evidence, Receipts, Registration, Series};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, String>;
type Inventory = BTreeMap<PathBuf, (u64, String)>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", cycle_encoder::sha(bytes))
}
fn time_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
}
fn cpu_ms() -> i64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

fn bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(&serde_json::to_value(value).map_err(err)?).map_err(err)
}

fn inventory(root: &Path) -> Result<Inventory> {
    fn collect(root: &Path, p: &Path, out: &mut Inventory) -> Result<()> {
        for e in fs::read_dir(p).map_err(err)? {
            let p = e.map_err(err)?.path();
            let rel = p.strip_prefix(root).map_err(err)?.to_owned();
            let meta = p.symlink_metadata().map_err(err)?;
            if meta.is_dir() {
                out.insert(rel, (0, "directory".into()));
                collect(root, &p, out)?;
            } else if meta.is_symlink() {
                out.insert(
                    rel,
                    (
                        0,
                        format!("link to {}", fs::read_link(p).map_err(err)?.display()),
                    ),
                );
            } else if meta.is_file() {
                out.insert(rel, (meta.len(), sha(&fs::read(p).map_err(err)?)));
            } else {
                return Err("unexpected entry in evidence".into());
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    collect(root, root, &mut out)?;
    Ok(out)
}

fn size(inv: &Inventory) -> u64 {
    inv.values().map(|(len, _)| len).sum()
}

fn store(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = fs::File::create_new(path).map_err(err)?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(err)?;
    fs::File::open(path.parent().ok_or("missing record parent")?)
        .and_then(|p| p.sync_all())
        .map_err(err)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum Mode {
    Register,
    Train,
    Resume,
    Seal,
    Read,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    mode: Mode,
    plan: Registration,
    issued: Option<Receipts>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    pid: u32,
    received: Receipts,
    evidence: Option<Evidence>,
}

fn receipt_path(base: &Path, series: Series, r: &Receipts) -> PathBuf {
    let index = r.windows.len() + usize::from(r.seal.is_some());
    base.join("outside")
        .join(format!("{series:?}-{index}.json"))
}

fn retain(base: &Path, plan: &Registration, r: &Receipts) -> Result<()> {
    store(&receipt_path(base, plan.series, r), &bytes(r)?)?;
    eprintln!(
        "{}",
        json!({"issued":r,"run":plan.run_id,"pid":std::process::id(),"unix_ms":time_ms(),"cpu_ms":cpu_ms()})
    );
    Ok(())
}

fn confirm(base: &Path, series: Series, r: &Receipts) -> Result<()> {
    if fs::read(receipt_path(base, series, r)).map_err(err)? != bytes(r)? {
        return Err("lost or changed external receipt".into());
    }
    Ok(())
}

fn child(base: &Path) -> Result<()> {
    let request: Request = serde_json::from_reader(std::io::stdin().lock()).map_err(err)?;
    let Request { mode, plan, issued } = request;
    let root = base.join(format!("{:?}", plan.series));
    if fs::read(base.join("outside").join(format!("{:?}.json", plan.series))).map_err(err)?
        != bytes(&plan)?
    {
        return Err("operator pin changed".into());
    }
    if let Some(r) = &issued {
        confirm(base, plan.series, r)?;
    }
    let mut evidence = None;
    let received = match (mode, issued) {
        (Mode::Register, None) => {
            let r = plan.register(&root)?;
            retain(base, &plan, &r)?;
            r
        }
        (Mode::Train, Some(r)) if r.windows.is_empty() => {
            let mut last = r.clone();
            evidence = Some(plan.train(&root, &r, |next| {
                retain(base, &plan, next)?;
                last = next.clone();
                Ok(())
            })?);
            last
        }
        (Mode::Resume, Some(r)) if plan.series == Series::B && r.windows.len() == 1 => {
            let mut last = r.clone();
            evidence = Some(plan.train(&root, &r, |next| {
                retain(base, &plan, next)?;
                last = next.clone();
                Ok(())
            })?);
            last
        }
        (Mode::Seal, Some(r)) => {
            let sealed = plan.seal(&root, &r)?;
            retain(base, &plan, &sealed)?;
            sealed
        }
        (Mode::Read, Some(r)) => {
            evidence = Some(match plan.series {
                Series::A => {
                    let frozen = plan.read(&root, &r)?;
                    if frozen.registration() != &plan || frozen.receipts() != &r {
                        return Err("wrong frozen identity".into());
                    }
                    frozen.evidence().clone()
                }
                Series::B => plan.audit(&root, &r)?,
            });
            r
        }
        _ => return Err("invalid child operation".into()),
    };
    let pid = std::process::id();
    eprintln!(
        "{}",
        json!({"finished":mode,"run":plan.run_id,"cpu_ms":cpu_ms(),"pid":pid,"unix_ms":time_ms()})
    );
    serde_json::to_writer(
        std::io::stdout().lock(),
        &Response {
            pid,
            received,
            evidence,
        },
    )
    .map_err(err)
}

struct Operator {
    base: PathBuf,
    pids: BTreeSet<u32>,
    start: Instant,
    peak_bytes: u64,
}

impl Operator {
    fn invoke(
        &mut self,
        plan: &Registration,
        mode: Mode,
        issued: Option<&Receipts>,
    ) -> Result<Response> {
        if self.start.elapsed().as_secs() >= 1800 {
            return Err("time budget".into());
        }
        let before = inventory(&self.base)?;
        let request = Request {
            mode,
            plan: plan.clone(),
            issued: issued.cloned(),
        };
        let start = Instant::now();
        let mut child = Command::new("/proc/self/exe")
            .arg("child-v1")
            .arg(&self.base)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(err)?;
        let pid = child.id();
        eprintln!(
            "{}",
            json!({"starting":mode,"series":plan.series,"parent":std::process::id(),
            "child":pid,"unix_ms":time_ms(),"executable":plan.binding.executable,"prior":issued,
            "elapsed_ms":self.start.elapsed().as_millis(),"bytes_before":size(&before)})
        );
        let write = child
            .stdin
            .take()
            .ok_or("child stdin")?
            .write_all(&bytes(&request)?);
        let output = child.wait_with_output().map_err(err)?;
        let after = inventory(&self.base)?;
        self.peak_bytes = self.peak_bytes.max(size(&after));
        eprintln!(
            "{}",
            json!({"ended":mode,"child":pid,"unix_ms":time_ms(),"code":output.status.code(),
            "wall_ms":start.elapsed().as_millis(),"bytes_after":size(&after)})
        );
        if !output.status.success() {
            return Err(format!("{mode:?} child failed: {}", output.status));
        }
        write.map_err(err)?;
        let response: Response = serde_json::from_slice(&output.stdout).map_err(err)?;
        if !self.pids.insert(pid) || response.pid != pid || self.peak_bytes > 1280 << 20 {
            return Err("PID or storage bound".into());
        }
        confirm(&self.base, plan.series, &response.received)?;
        if matches!(mode, Mode::Read) && (before != after || issued != Some(&response.received)) {
            return Err("reader modified evidence".into());
        }
        if let Some(e) = &response.evidence {
            eprintln!("{}", json!({"mode":mode,"run":plan.run_id,"evidence":e}));
        }
        Ok(response)
    }
}

fn check_evidence(e: &Evidence, n: usize) -> Result<()> {
    if e.windows.len() != n || e.probe.is_some() != (n == 2) {
        return Err("missing windows or probe".into());
    }
    let mut prior = &e.initial;
    for (i, w) in e.windows.iter().enumerate() {
        let t = (i + 1) as u64;
        let loss = f32::from_bits(w.loss_bits);
        if w.rows != 200
            || w.end_tick != 200 * t
            || w.groups != [200 * t, 20 * t, 0]
            || !w.optimizer_step
            || !loss.is_finite()
            || loss < 0.
            || w.model_paths != 56
            || w.moment_paths != 24
            || w.moment_time != t
            || w.current.weights == prior.weights
            || w.current.projection == prior.projection
            || (i == 0 && w.projection_nonzero != [true, true])
        {
            return Err("unexpected training evidence".into());
        }
        prior = &w.current;
    }
    Ok(())
}

fn verify() -> Result<()> {
    let start = Instant::now();
    let parent = std::process::id();
    let base = tempfile::Builder::new()
        .prefix("verify-parent-training-")
        .tempdir_in(std::env::var_os("TMPDIR").ok_or("dedicated TMPDIR required")?)
        .map_err(err)?
        .keep();
    let outside = base.join("outside");
    fs::create_dir(&outside).map_err(err)?;
    let a = base.join("A");
    let b = base.join("B");
    fs::create_dir(&a).map_err(err)?;
    fs::create_dir(&b).map_err(err)?;
    let nonce = format!("{parent}-{}", time_ms());
    let ap = Registration::prospective(Series::A, &format!("A-{nonce}"))?;
    let bp = Registration::prospective(Series::B, &format!("B-{nonce}"))?;
    if ap.run_id == bp.run_id || ap.binding != bp.binding || ap.sources != bp.sources {
        return Err("operator pin mismatch".into());
    }
    // Compare the embedded table with the operator's actual checkout, before
    // either registration exists. No run output supplies a trust anchor.
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, digest) in &ap.sources {
        if sha(&fs::read(workspace.join(name)).map_err(err)?) != *digest {
            return Err(format!("operator source mismatch: {name}"));
        }
    }
    if sha(&fs::read("/proc/self/exe").map_err(err)?) != ap.binding.executable {
        return Err("operator executable mismatch".into());
    }
    store(&outside.join("A.json"), &bytes(&ap)?)?;
    store(&outside.join("B.json"), &bytes(&bp)?)?;
    eprintln!(
        "{}",
        json!({"start":"verify-v1","parent":parent,"unix_ms":time_ms(),"base":base,
        "designated":ap.run_id,"comparison":bp.run_id,"binding":ap.binding,"sources":ap.sources,
        "expected_registration":[sha(&bytes(&ap)?),sha(&bytes(&bp)?)]})
    );
    let mut operator = Operator {
        base: base.clone(),
        pids: BTreeSet::from([parent]),
        start,
        peak_bytes: 0,
    };
    let a0 = operator.invoke(&ap, Mode::Register, None)?.received;
    let b0 = operator.invoke(&bp, Mode::Register, None)?.received;
    if a0.registration != sha(&bytes(&ap)?) || b0.registration != sha(&bytes(&bp)?) {
        return Err("registration identity".into());
    }
    let ac = operator.invoke(&ap, Mode::Train, Some(&a0))?;
    let b1 = operator.invoke(&bp, Mode::Train, Some(&b0))?;
    let a_train = ac.evidence.ok_or("missing A evidence")?;
    let b_first = b1.evidence.ok_or("missing B1 evidence")?;
    check_evidence(&a_train, 2)?;
    check_evidence(&b_first, 1)?;
    if a_train.initial != b_first.initial || a_train.windows[0] != b_first.windows[0] {
        return Err("independent initialization or first-window mismatch".into());
    }
    let br = operator.invoke(&bp, Mode::Resume, Some(&b1.received))?;
    let b_train = br.evidence.ok_or("missing B evidence")?;
    check_evidence(&b_train, 2)?;
    if a_train != b_train {
        return Err("resume differs from continuous training".into());
    }
    let ar = operator
        .invoke(&ap, Mode::Seal, Some(&ac.received))?
        .received;
    let b_receipts = operator
        .invoke(&bp, Mode::Seal, Some(&br.received))?
        .received;
    let originals = inventory(&base)?;
    for (pin, issued) in [(&ap, &ar), (&bp, &b_receipts)] {
        for n in 0..=2 {
            let mut receipt = issued.clone();
            receipt.windows.truncate(n);
            receipt.seal = None;
            confirm(&base, pin.series, &receipt)?;
        }
        let read = operator.invoke(pin, Mode::Read, Some(issued))?;
        if read.evidence.as_ref() != Some(&a_train) {
            return Err("cold read or probe mismatch".into());
        }
    }
    if operator.pids.len() != 10 {
        return Err("missing child mode".into());
    }
    let scratch = base.join("negative");
    let negatives = negative::verify(&a, &b, &ap, &bp, &ar, &b_receipts, &scratch)?;
    if scratch.exists() || inventory(&base)? != originals {
        return Err("negative test changed originals".into());
    }
    independent::verify(
        &a,
        &b,
        &ap,
        &bp,
        &ar,
        &b_receipts,
        &base.join("independent"),
    )?;
    if inventory(&base)? != originals {
        return Err("independent test changed originals".into());
    }
    if start.elapsed().as_secs() >= 1800 {
        return Err("wall time exceeded".into());
    }
    println!(
        "{}",
        json!({"verified":"software_verification","parent":parent,"pids":operator.pids,
        "finished_unix_ms":time_ms(),"wall_ms":start.elapsed().as_millis(),"parent_cpu_ms":cpu_ms(),
        "base":base,"retained_bytes":size(&originals),"inventory":sha(&bytes(&originals)?),
        "designated":ar,"comparison":b_receipts,"raw_receipts_equal":ar==b_receipts,
        "evidence":a_train,"equal_semantics":true,"equal_readout_and_forward":true,
        "reader_writes":0,"steps":4,"train_rows":800,"distinct_train_origins":400,
        "negative_cases":negatives,"independent":"passed","evaluation":false,
        "non_train_origins":0,"live":false,"experience_credit":0,"qualification":"NOT_QUALIFIED",
        "subjective_experience_verdict":"not_determined"})
    );
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [mode] if mode == "verify-v1" => verify(),
        [mode, base] if mode == "child-v1" => child(Path::new(base)),
        _ => Err("expected verify-v1".into()),
    }
}
