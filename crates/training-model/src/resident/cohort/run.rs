//! The only training/forecast entry. Private construction enforces the order
//! in which information is permitted to become available.
use super::{
    Entry, GENERATION, Registry, Result, SOFTWARE, Sample, encode, err,
    evidence::Archive,
    forecast, independent, learn,
    stream::{Usage, usage},
};
use emo_training_data::{Kind, Row, Split};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};

#[derive(Serialize, Default)]
struct Reach {
    preparation: u64,
    history: u64,
    yes: u64,
    declined: u64,
    joint_success: u64,
    correction: u64,
    reunion: u64,
    revisit: u64,
}
impl Reach {
    fn observe(&mut self, s: &Sample) {
        self.preparation += u64::from(s.audit.prepared);
        self.history += u64::from(s.audit.matched);
        self.yes += u64::from(s.obs.partner_response == Some(true));
        self.declined += u64::from(s.obs.partner_response == Some(false));
        self.joint_success += u64::from(s.facts.joint.is_some_and(|(_, success)| success));
        self.correction += u64::from(s.facts.corrected);
        self.reunion += u64::from(s.facts.reunited);
        self.revisit += u64::from(s.facts.revisited);
    }
    fn reached(&self) -> bool {
        ![
            self.preparation,
            self.history,
            self.yes,
            self.declined,
            self.joint_success,
            self.correction,
            self.reunion,
        ]
        .contains(&0)
    }
}

#[derive(Default, Serialize, PartialEq, Eq)]
struct Counts {
    short: u64,
    long: u64,
    rows: u64,
    mid: u64,
    slow: u64,
    crossings: u64,
    horizons: [u64; 5],
}
impl Counts {
    fn observe(&mut self, kind: Kind, row: &Row) {
        self.rows += 1;
        self.mid += u64::from(row.mid_update);
        self.slow += u64::from(row.slow_update);
        self.crossings +=
            u64::from(kind == Kind::Long && row.tick > 1 && (row.tick - 1).is_multiple_of(1200));
        for (count, pred) in self.horizons.iter_mut().zip(&row.future) {
            *count += u64::from(pred.observed.is_some());
        }
    }
}

#[derive(Serialize)]
struct Raw<'a> {
    id: &'a str,
    version: u8,
    generation: &'static str,
    purpose: &'static str,
    sample: &'a Sample,
    row: &'a Row,
}
fn series(
    registry: &Registry,
    id: &Entry,
    window: &[Row],
    totals: &mut Counts,
    archive: &mut Archive,
) -> Result<()> {
    let before = usage();
    archive.record(
        "series-open",
        json!({"entry":id,"roles":["survey","observe"],"clip":[1,id.ticks],
        "registry":registry.digest(),"purpose":"raw teacher verification, no recurrent inference"}),
    )?;
    let mut audit = independent::Stream::new(id)?;
    let mut rows = registry.rows(id)?;
    let mut plain = registry.observations(id)?;
    let mut reach = Reach::default();
    let mut transcript = Sha256::new();
    let mut length = 0_u64;
    let mut n = 0;
    while let Some((s, row)) = rows.read()? {
        let o = plain.read()?.ok_or("ordinary walk ended early")?;
        if let Err(reason) = audit.push(&row, &s, &o) {
            archive.record("series-rejected",json!({"entry":id.id,"previous_rows":n,"length":length,"sha256":format!("sha256:{:x}",transcript.finalize()),"reach":reach,"current":s,"row":row,"ordinary":o,"error":reason}))?;
            return Err(reason);
        }
        let bytes = encode(&Raw {
            id: &id.id,
            version: 1,
            generation: GENERATION,
            purpose: SOFTWARE,
            sample: &s,
            row: &row,
        })?;
        // The length prefix fixes each boundary; order includes tick.
        transcript.update((bytes.len() as u64).to_le_bytes());
        transcript.update(&bytes);
        length += 8 + bytes.len() as u64;
        reach.observe(&s);
        totals.observe(id.kind, &row);
        n += 1;
    }
    if n != id.ticks || plain.read()?.is_some() {
        return Err("wrong terminal time".into());
    }
    let first = id.kind == Kind::Long && id.history == 0;
    let checked = audit.finish(first.then_some(window));
    archive.record("series",json!({
        "entry":id.id,"rows":n,"length":length,"sha256":format!("sha256:{:x}",transcript.finalize()),
        "before":before,"after":usage(),"end":{"ordinary":plain.checkpoint()?.1,"labeled":rows.checkpoint()?.1},
        "reach":reach,"independent":checked.as_ref().ok(),"error":checked.as_ref().err(),
    }))?;
    checked?;
    if id.kind == Kind::Long && !reach.reached() {
        return Err(format!("unreached mechanism {}", id.id));
    }
    match id.kind {
        Kind::Short => totals.short += 1,
        Kind::Long => totals.long += 1,
    };
    Ok(())
}

fn execute(archive: &mut Archive) -> Result<()> {
    let registry = archive.begin()?;
    let checks = independent::plan(registry.entries())?;
    let refused = registry.check_reservations()?;
    for entry in registry
        .entries()
        .iter()
        .filter(|e| e.split != Split::Train)
    {
        if registry.rows(entry).is_ok()
            || registry.observations(entry).is_ok()
            || registry.restore_rows(entry, &[], "").is_ok()
            || registry.restore_observations(entry, &[], "").is_ok()
            || independent::Stream::new(entry).is_ok()
        {
            return Err("reservation exposed".into());
        }
    }
    if usage() != Usage::default() {
        return Err("work before entry validation".into());
    }
    archive.record("authorized",json!({"independent":checks,"role_denials":refused,
        "reservations":208,"other_denials_per_reservation":["rows","observations","restore_rows","restore_observations","independent"]}))?;
    archive.check()?;
    let (frozen, window) = learn::fit(&registry, archive)?;
    forecast::verify(&registry, frozen, archive)?;
    let mut totals = Counts::default();
    for entry in registry
        .entries()
        .iter()
        .filter(|e| e.split == Split::Train)
    {
        series(&registry, entry, &window, &mut totals, archive)?;
    }
    let expected = Counts {
        short: 800,
        long: 32,
        rows: 7_872_000,
        mid: 787_200,
        slow: 13_120,
        crossings: 5_728,
        horizons: [7_863_680, 7_830_400, 7_622_400, 6_720_000, 5_760_000],
    };
    let u = usage();
    let expected_usage = Usage {
        initialized: 6 + 3 + 7 * 832,
        steps: 42_360 + 6 * 200 + 2 * 1212 + 1197 + 240 + 7 * expected.rows,
        lookahead: 5 * 833,
        observed: 2 * 1212 + 1197 + expected.rows,
        labeled: 200 + expected.rows,
        projected: 200 + 2 * 1212,
        gradient_steps: 1,
        issued: 12,
        reversed: 5,
        branches: 24,
        branch_reads: 240,
        ..Usage::default()
    };
    archive.record("totals",json!({"expected":expected,"actual":totals,"expected_usage":expected_usage,"actual_usage":u}))?;
    if totals != expected || u != expected_usage {
        return Err("unexpected cohort coverage or use".into());
    }
    archive.check()?;
    archive.record("complete",json!({
        "train_exposed":832,"registered_assessments":0,"validation_test_generated":0,
        "training":"one 200-row fast update on ordinary continuation, not an intervention target",
        "forecast":"software comparison only, no accuracy or generalization decision",
        "qualification":"NOT_QUALIFIED","experience_credit":0,"subjective_experience_verdict":"not_determined",
        "birth":false,"live":false
    }))?;
    archive.check()
}

fn check_environment() -> Result<PathBuf> {
    if !env::args_os().skip(1).eq(["verify-v1"])
        || env::var("RAYON_NUM_THREADS").as_deref() != Ok("1")
        || !cfg!(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_endian = "little"
        ))
        || cfg!(any(feature = "wgpu", debug_assertions))
        || usage() != Usage::default()
    {
        return Err(
            "requires fresh verify-cohort verify-v1, Linux x86_64 release Flex and Rayon 1".into(),
        );
    }
    let limits = fs::read_to_string("/proc/self/limits").map_err(err)?;
    for (key, limit) in [
        ("Max cpu time", "1800"),
        ("Max address space", "12884901888"),
    ] {
        if !limits
            .lines()
            .filter_map(|line| line.strip_prefix(key))
            .any(|values| values.split_whitespace().take(2).eq([limit, limit]))
        {
            return Err(format!("wrong process limit {key}"));
        }
    }
    Ok(PathBuf::from(
        env::var_os("TMPDIR").ok_or("dedicated TMPDIR required")?,
    ))
}

/// Run the fixed software check in a fresh dedicated verification process.
/// Reads neither an existing model nor a saved training example.
pub fn verify_v1() -> Result<()> {
    let mut archive = Archive::new(&check_environment()?)?;
    println!("evidence={}", archive.root().display());
    if let Err(reason) = execute(&mut archive) {
        let failure = archive.record(
            "halt",
            json!({"error":reason,"status":"partial; exposure retained, do not resume training"}),
        );
        if let Err(e) = failure {
            eprintln!("halt receipt failed {e}")
        }
        eprintln!("partial receipt={:?}", archive.tail());
        return Err(reason);
    }
    println!(
        "train=832 rows=7872000 updates=1 forecasts=12 reversed=5 branches=24 observations=240 validation_test=0 NOT_QUALIFIED not_determined"
    );
    println!(
        "final_receipt={}",
        archive.tail().ok_or("missing final receipt")?
    );
    Ok(())
}
