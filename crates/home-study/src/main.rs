mod capture;
mod external;
mod policy;
mod world;
use clap::{Parser, Subcommand, ValueEnum};
use policy::{ARMS, evaluate};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};
use world::{draw, history, matched};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn require(ok: bool, message: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(message.to_string().into())
    }
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}
#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    cmd: Command,
}
#[derive(Subcommand)]
enum Command {
    Register {
        dir: PathBuf,
        #[arg(value_enum)]
        phase: Phase,
        #[arg(long)]
        qualification_registry: Option<PathBuf>,
    },
    Pilot {
        dir: PathBuf,
        expected_sha: String,
    },
    VerifyImport {
        dir: PathBuf,
        expected_sha: String,
        bundle: PathBuf,
    },
    /// Read a pinned historical or current registration without executing or upgrading it.
    InspectRegistration {
        dir: PathBuf,
        expected_sha: String,
    },
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, ValueEnum)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Pilot,
    Confirmation,
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Unit {
    world: u64,
    evaluations: Vec<u64>,
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: String,
    phase: Phase,
    source_sha256: String,
    qualification_registry_sha256: Option<String>,
    units: Vec<Unit>,
    protocol: String,
}
const PROTOCOL: &str = include_str!("../PROTOCOL.md");
fn source_hash() -> String {
    let mut hash = Sha256::new();
    for (name, bytes) in [
        ("main", include_str!("main.rs")),
        ("policy", include_str!("policy.rs")),
        ("world", include_str!("world.rs")),
        ("external", include_str!("external.rs")),
        ("capture", include_str!("capture.rs")),
        ("protocol", PROTOCOL),
        ("core", include_str!("../../value-formation/src/lib.rs")),
        (
            "meaning",
            include_str!("../../value-formation/src/meaning.rs"),
        ),
        (
            "choice",
            include_str!("../../value-formation/src/choice.rs"),
        ),
        (
            "credit",
            include_str!("../../value-formation/src/ledger.rs"),
        ),
        ("lock", include_str!("../../../Cargo.lock")),
    ] {
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes.as_bytes());
    }
    format!("{:x}", hash.finalize())
}
fn plan(phase: Phase, registry: Option<String>) -> Plan {
    let (worlds, seeds, base) = match phase {
        Phase::Pilot => (24, 1, 0x120f_2400),
        Phase::Confirmation => (40, 3, 0x120f_4000),
    };
    Plan {
        version: "F-HOME-02/4".into(),
        phase,
        source_sha256: source_hash(),
        qualification_registry_sha256: registry,
        protocol: match phase {
            Phase::Pilot => PROTOCOL.into(),
            Phase::Confirmation => format!(
                "{PROTOCOL}\n{}\n{}\n{}",
                include_str!("../CONFIRMATION_V2.md"),
                include_str!("../BENCH_MEASUREMENTS_V3.md"),
                include_str!("../PAIRED_HISTORIES_V4.md")
            ),
        },
        units: (0..worlds)
            .map(|i| Unit {
                world: draw(base + i),
                evaluations: (0..seeds).map(|j| draw(base + 1000 + i * 3 + j)).collect(),
            })
            .collect(),
    }
}
fn register(dir: &Path, phase: Phase, registry: Option<&Path>) -> Result<String> {
    let reg = registry.map(fs::read).transpose()?;
    require(
        phase == Phase::Confirmation || reg.is_none(),
        "pilot cannot register qualified arms",
    )?;
    if let Some(bytes) = reg.as_deref() {
        external::verify_registry(bytes)?;
    }
    let b = serde_json::to_vec_pretty(&plan(phase, reg.as_deref().map(digest)))?;
    fs::create_dir(dir)?;
    write_new(&dir.join("registration.json"), &b)?;
    if let Some(reg) = reg {
        write_new(&dir.join("qualification.json"), &reg)?;
    }
    let h = digest(&b);
    write_new(&dir.join("registration.sha256"), h.as_bytes())?;
    Ok(h)
}
fn read_registration(dir: &Path, expected: &str) -> Result<Plan> {
    let b = fs::read(dir.join("registration.json"))?;
    require(
        digest(&b) == expected && fs::read_to_string(dir.join("registration.sha256"))? == expected,
        "registration digest mismatch",
    )?;
    let p: Plan = serde_json::from_slice(&b)?;
    require(
        matches!(
            p.version.as_str(),
            "F-HOME-02/1" | "F-HOME-02/2" | "F-HOME-02/3" | "F-HOME-02/4"
        ),
        "unsupported study registration",
    )?;
    Ok(p)
}
fn load(dir: &Path, expected: &str) -> Result<Plan> {
    let p = read_registration(dir, expected)?;
    require(
        p == plan(p.phase, p.qualification_registry_sha256.clone()),
        "frozen study source, protocol or seed schedule differs",
    )?;
    Ok(p)
}
fn inspect(dir: &Path, expected: &str) -> Result<serde_json::Value> {
    let p = read_registration(dir, expected)?;
    if let Some(pin) = &p.qualification_registry_sha256 {
        require(
            digest(&fs::read(dir.join("qualification.json"))?) == *pin,
            "qualification registry digest mismatch",
        )?;
    }
    Ok(
        json!({"registration_sha256":expected,"version":p.version,"phase":p.phase,"source_sha256":p.source_sha256,
        "matches_current_runner":p==plan(p.phase,p.qualification_registry_sha256.clone()),
        "qualification_registry_sha256":p.qualification_registry_sha256,"worlds":p.units.len(),"official_R09":"NOT_RUN"}),
    )
}
fn order(seed: u64) -> [usize; 3] {
    const PERMS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [1, 2, 0],
        [2, 0, 1],
        [0, 2, 1],
        [1, 0, 2],
        [2, 1, 0],
    ];
    PERMS[(seed % 6) as usize]
}
fn bootstrap(d: &[i32]) -> [f64; 2] {
    let mut means = vec![];
    for i in 0..2000u64 {
        let sum: i32 = (0..d.len())
            .map(|j| d[(draw(i * 1000 + j as u64) % d.len() as u64) as usize])
            .sum();
        means.push(f64::from(sum) / d.len() as f64);
    }
    means.sort_by(f64::total_cmp);
    [means[49], means[1949]]
}
fn pilot(dir: &Path, expected: &str) -> Result<serde_json::Value> {
    let p = load(dir, expected)?;
    require(
        p.phase == Phase::Pilot,
        "reference runner accepts pilot registrations only",
    )?;
    // The reservation prevents racing/replacing a prior attempt. Incomplete
    // attempts keep their reservation, artifacts and registration for audit.
    let out = dir.join("pilot");
    fs::create_dir(&out)?;
    let start = Instant::now();
    let mut totals = [[0u32; 2]; 4];
    let mut differences = vec![];
    let mut rows = 0;
    let mut renames = 0;
    let mut replacement_changes = 0;
    let mut reads = 0;
    let mut n_received = 0;
    let mut artifacts = vec![];
    for unit in &p.units {
        let ev = unit.evaluations[0];
        let ord = order(ev);
        let mut normal = [[0usize; 2]; 4];
        for variant in ["original", "rename", "replacement"] {
            let mut worlds = [
                history(unit.world, true, variant == "rename")?,
                history(unit.world, false, variant == "rename")?,
            ];
            for w in &mut worlds {
                w.greet(variant == "replacement");
                w.verify()?;
            }
            matched(&worlds[0], &worlds[1])?;
            let hstart = (ev % 2) as usize;
            for i in 0..2 {
                let h = (i + hstart) % 2;
                let w = &worlds[h];
                let mut decisions = vec![];
                let astart = ((ev >> 8) % 4) as usize;
                for k in 0..4 {
                    let a = (k + astart) % 4;
                    let result = evaluate(w, ARMS[a], ord)?;
                    if variant == "original" {
                        normal[a][h] = result.selected;
                        totals[a][h] += u32::from(result.selected == 0);
                    }
                    if variant == "rename" {
                        require(
                            result.selected == normal[a][h],
                            "cosmetic rename changed decision",
                        )?;
                        renames += 1;
                    }
                    if variant == "replacement" {
                        replacement_changes += usize::from(result.selected != normal[a][h]);
                    }
                    reads += result
                        .queries
                        .iter()
                        .flatten()
                        .map(|q| q.recalled.len())
                        .sum::<usize>();
                    n_received += result.result.len();
                    rows += 1;
                    decisions.push(result);
                }
                let filename = format!("{}-{h}-{variant}.json", unit.world);
                let bytes = serde_json::to_vec(
                    &json!({"world_seed":unit.world,"evaluation_seed":ev,"shared":h==0,"identity":variant,"world":w,"decisions":decisions}),
                )?;
                write_new(&out.join(&filename), &bytes)?;
                artifacts.push(json!({"path":filename,"sha256":digest(&bytes)}));
            }
        }
        differences.push(
            i32::from(normal[0][0] == 0)
                - i32::from(normal[0][1] == 0)
                - i32::from(normal[1][0] == 0)
                + i32::from(normal[1][1] == 0),
        );
    }
    let average = f64::from(differences.iter().sum::<i32>()) / differences.len() as f64;
    let variance = differences
        .iter()
        .map(|v| (f64::from(*v) - average).powi(2))
        .sum::<f64>()
        / (differences.len() - 1) as f64;
    let summary = json!({"phase":"reference_feasibility_only","official_R09":"NOT_RUN","registration_sha256":expected,"units":differences.len(),"seeds_per_unit":1,
        "evaluation_rows":rows,"arm_order":ARMS,"per_arm_primary_first_choices_shared_parallel":totals,"per_world_reference_minus_no_significance_interactions":differences,
        "descriptive_interaction":average,"world_sample_variance":variance,"descriptive_paired_world_percentile_interval":bootstrap(&differences),"unchanged_rename_choices":renames,
        "changed_replacement_choices":replacement_changes,"actual_memory_receipts_read":reads,"actual_tokens":0,"observed_postchoice_events":n_received,"wall_ms":start.elapsed().as_millis(),
        "qualification_gaps":["independently qualified fully integrated learned T and matched ablations","authenticated frozen historical B3-v1","controlled live transfer and qualified model predictor"]});
    write_new(
        &out.join("artifacts.json"),
        &serde_json::to_vec_pretty(&artifacts)?,
    )?;
    write_new(
        &out.join("summary.json"),
        &serde_json::to_vec_pretty(&summary)?,
    )?;
    Ok(summary)
}
fn run() -> Result<()> {
    match Args::parse().cmd {
        Command::Register {
            dir,
            phase,
            qualification_registry,
        } => println!(
            "{}",
            register(&dir, phase, qualification_registry.as_deref())?
        ),
        Command::Pilot { dir, expected_sha } => println!(
            "{}",
            serde_json::to_string_pretty(&pilot(&dir, &expected_sha)?)?
        ),
        Command::VerifyImport {
            dir,
            expected_sha,
            bundle,
        } => println!("{}", external::verify(&dir, &expected_sha, &bundle)?),
        Command::InspectRegistration { dir, expected_sha } => {
            println!("{}", inspect(&dir, &expected_sha)?)
        }
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use policy::Arm;
    #[test]
    fn matched_fixtures_validate_and_reject_lost_resources_and_wrong_causes() -> Result<()> {
        let a = history(641, true, false)?;
        let b = history(641, false, false)?;
        matched(&a, &b)?;
        assert!(
            a.log
                .iter()
                .any(|e| e.verb == "inspect_delivery" && !e.open)
        );
        assert!(a.log.iter().any(|e| e.verb == "inspect_delivery" && e.open));
        let mut mismatch = b.clone();
        mismatch.state.wood -= 1;
        assert!(matched(&a, &mismatch).is_err());
        let mut bad = a.clone();
        bad.log[2].causes.pop();
        assert!(bad.verify().is_err());
        let mut bad = a.clone();
        bad.log[1].worker_site = bad.names.sites[2].clone();
        assert!(bad.verify().is_err());
        let mut bad = a.clone();
        bad.state.open[1] = false;
        assert!(matched(&bad, &bad).is_err());
        let mut bad = a.clone();
        bad.state.position += 5;
        assert!(bad.perform(0).is_err());
        for slot in 0..3 {
            let mut c = a.clone();
            let read = c.perform(slot)?;
            assert_eq!(read.delivered_after - read.delivered_before, 1);
            assert_eq!(read.causes.len(), if slot == 2 { 2 } else { 1 });
        }
        Ok(())
    }
    #[test]
    fn separate_interventions_preserve_general_memory_and_outcome_lineage() -> Result<()> {
        let w = history(332, true, false)?;
        let order = [0, 1, 2];
        let full = evaluate(&w, Arm::Reference, order)?;
        let off = evaluate(&w, Arm::NoSignificance, order)?;
        let fixed = evaluate(&w, Arm::FixedPrior, order)?;
        let ordinary = evaluate(&w, Arm::OrdinaryMemory, order)?;
        for row in [&full, &off, &fixed, &ordinary] {
            assert_eq!(
                (
                    row.candidate_slots,
                    row.target_read_slots,
                    row.memory_slots,
                    row.tokens
                ),
                (3, 6, 18, 0)
            );
            assert_eq!(row.credited_before, world::ROUNDS as u64);
            assert_eq!(row.credited_after, row.credited_before + 1);
            for q in row.queries.iter().flatten() {
                for id in &q.recalled {
                    assert!(
                        w.log
                            .iter()
                            .any(|e| &e.id == id && e.verb == "inspect_delivery")
                    );
                }
            }
        }
        let recalled = |r: &policy::Evaluation| {
            r.queries
                .iter()
                .flatten()
                .map(|q| q.recalled.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(recalled(&full), recalled(&off));
        assert_eq!(recalled(&full), recalled(&ordinary));
        assert!(full.signature_records_before > 0);
        assert_eq!(off.signature_records_before, 0);
        assert_eq!(ordinary.resulting_site_evidence, 0);
        assert_eq!(fixed.weight_updates_before, 0);
        assert_eq!(
            ordinary.choice.previous_weights,
            value_formation::UNIFORM_WEIGHTS
        );
        assert!(full.weight_updates_before > 0);
        assert_eq!(full.choice.previous_weights, off.choice.previous_weights);
        assert_eq!(
            full.queries[0][0].prior_evidence,
            fixed.queries[0][0].prior_evidence
        );
        Ok(())
    }
    #[test]
    fn rename_preserves_evidence_replacement_does_not_inherit_it() -> Result<()> {
        let mut w = history(77, true, false)?;
        let mut renamed = history(77, true, true)?;
        let mut different = w.clone();
        w.greet(false);
        renamed.greet(false);
        different.greet(true);
        assert_ne!(w.names, renamed.names);
        assert_eq!(w.state.time, different.state.time);
        let eval = |w: &world::World| evaluate(w, Arm::Reference, [2, 0, 1]);
        let a = eval(&w)?;
        let b = eval(&renamed)?;
        let c = eval(&different)?;
        assert_eq!(a.choice, b.choice);
        assert_ne!(a.current_peer, b.current_peer);
        assert!(a.queries[0][1].prior_evidence > 0);
        assert_eq!(a.queries[0][1].recalled, b.queries[0][1].recalled);
        assert_eq!(c.queries[0][1].prior_evidence, 0);
        assert!(c.queries[0][1].recalled.is_empty());
        assert!(c.queries[1][0].prior_evidence > 0);
        Ok(())
    }
    #[test]
    fn registrations_are_exclusive_and_disjoint() -> Result<()> {
        let root = tempfile::tempdir()?;
        let p = root.path().join("pilot");
        let c = root.path().join("confirm");
        let h = register(&p, Phase::Pilot, None)?;
        let h2 = register(&c, Phase::Confirmation, None)?;
        let a = load(&p, &h)?;
        let b = load(&c, &h2)?;
        assert_eq!(a.units.len(), 24);
        assert_eq!(b.units.len(), 40);
        assert!(
            b.units
                .iter()
                .all(|u| u.evaluations.len() == 3 && a.units.iter().all(|x| x.world != u.world))
        );
        assert!(register(&p, Phase::Pilot, None).is_err());
        assert!(load(&p, &h2).is_err());
        assert!(pilot(&c, &h2).is_err());
        assert!(external::verify(&c, &h2, root.path()).is_err());
        fs::write(p.join("registration.json"), b"{}")?;
        assert!(load(&p, &h).is_err());
        Ok(())
    }
}
