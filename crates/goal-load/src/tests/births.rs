//! Process creation windows use actual submission and observation times.
//! The tick scale comes from the trial, never the machine replaying it.
use super::{
    journal::{replace_lines, reseal, stop},
    *,
};
use process::{Birth, BirthHistory};

const B: u64 = 124 * SECOND;
const ORDER: &str = "impossible process start order";

#[test]
fn tick_limits_and_nonadjacent_windows() -> Result<()> {
    let first = Birth {
        pid: 20,
        ticks: 100,
        submitted: MS,
        confirmed: 2 * MS,
    };
    for (hz, gap, increase, possible) in [
        (100, 0, 0, true),
        (100, 10 * MS - 1, 0, true),
        (100, 10 * MS, 0, false),
        (100, 10 * MS, 1, true),
        (100, 10 * MS + 1, 1, true),
        (100, 9999 * MS, 998, false),
        (100, 9999 * MS, 999, true),
        (250, 4 * MS - 1, 0, true),
        (250, 4 * MS, 0, false),
        (250, 4 * MS, 1, true),
        (3, SECOND, 0, true),
        (u64::MAX, SECOND, 0, true),
    ] {
        let submitted = first.confirmed + gap;
        let second = Birth {
            pid: 12,
            ticks: first.ticks + increase,
            submitted,
            confirmed: submitted + MS,
        };
        for (a, b) in [(first, second), (second, first)] {
            let mut history = BirthHistory::default();
            history.record(hz, a)?;
            assert_eq!(
                history.record(hz, b).is_ok(),
                possible,
                "{hz}, {gap}, {increase}"
            );
        }
    }
    assert!(BirthHistory::default().record(0, first).is_err());
    for (hz, earlier, later, possible) in [
        (3, 101, 100, false), // order still matters for other conversions
        (100, u64::MAX, u64::MAX, false),
        (100, 1, u64::MAX, true),
        (SECOND, 1, u64::MAX, true),
    ] {
        let mut history = BirthHistory::default();
        history.record(
            hz,
            Birth {
                ticks: earlier,
                ..first
            },
        )?;
        let end = Birth {
            pid: 21,
            ticks: later,
            submitted: u64::MAX,
            confirmed: u64::MAX,
        };
        assert_eq!(history.record(hz, end).is_ok(), possible);
    }
    // Each adjacent gap is less than a tick. The first-to-last gap is not.
    let mut history = BirthHistory::default();
    history.record(100, first)?;
    history.record(
        100,
        Birth {
            pid: 21,
            submitted: 9 * MS,
            confirmed: 10 * MS,
            ..first
        },
    )?;
    assert!(
        history
            .record(
                100,
                Birth {
                    pid: 22,
                    submitted: 17 * MS,
                    confirmed: 18 * MS,
                    ..first
                }
            )
            .is_err()
    );
    println!(
        "AC6-7 pairwise birth checks in both orders, floor after subtraction, unequal tick rates and u64 limits"
    );
    Ok(())
}

// Adjust every occurrence of the selected identities, including their live
// samples. A mere comparison of Launched with Proof cannot catch these cases.
fn shift(log: &mut [Event], job: Option<usize>, cli: i64, decoder: i64) {
    for e in log.iter_mut().filter(|e| job.is_none_or(|j| j == e.job)) {
        match &mut e.action {
            Action::Launched {
                start_ticks: Some(t),
                ..
            } => *t = t.checked_add_signed(cli).unwrap(),
            Action::Read {
                value: Observation::Identified(proof),
                ..
            } => {
                proof.cli.stat.start = proof.cli.stat.start.checked_add_signed(cli).unwrap();
                proof.decoder.stat.start = proof
                    .decoder
                    .stat
                    .start
                    .checked_add_signed(decoder)
                    .unwrap();
            }
            Action::Read {
                value: Observation::Tick(s),
                ..
            } => {
                s.stat.start = s.stat.start.checked_add_signed(decoder).unwrap();
            }
            _ => {}
        }
    }
}

fn inspect(p: &Prepared, digest: &str, mut seal: Seal, log: &[Event]) -> Result<Value> {
    replace_lines(&p.root.join("2.workers"), log)?;
    seal.segments[2].worker_events = log.len() as u64;
    let pin = reseal(&p.root, seal)?;
    ledger::inspect(&p.root, digest, &pin, Mode::SelfTest)
}

#[test]
fn resealed_cli_decoder_and_stage_order() -> Result<()> {
    let temp = temporary()?;
    let (p, digest, _) = fixture(temp.path(), false)?;
    let meta = read(&p.root.join("sealed.json"))?;
    let original = lines::<Event>(&read(&p.root.join("2.workers"))?)?;
    // One wave has CLI births 12500 and decoder births 12547. The prior
    // stage's final CLI and decoder births were 11300 and 11347.
    for (kind, rejection) in [
        ("same tick and reused PID", None),
        ("earlier peer", Some(ORDER)),
        ("earlier wave", Some(ORDER)),
        ("earlier than decoder", Some(ORDER)),
        ("earlier stage", Some(ORDER)),
        ("earlier than prior decoder", Some(ORDER)),
        ("one tick short across stages", Some(ORDER)),
        ("reversed parallel decoders", None),
        ("decoder before peer CLI", None),
        ("large forward jump", None),
        (
            "same identity across stages",
            Some("repeated process identity"),
        ),
        ("same PID in stage", Some("duplicate identification")),
    ] {
        let mut log = original.clone();
        match kind {
            "same tick and reused PID" => {}
            "earlier peer" => shift(&mut log, Some(1), -600, 0),
            "earlier wave" => shift(&mut log, Some(2), -1600, 0),
            "earlier than decoder" => shift(&mut log, Some(2), -980, 0),
            "earlier stage" => shift(&mut log, None, -3000, -3000),
            "earlier than prior decoder" => shift(&mut log, None, -1180, -1180),
            "one tick short across stages" => shift(&mut log, None, -1, -1),
            "reversed parallel decoders" => shift(&mut log, Some(1), 0, -3),
            "decoder before peer CLI" => {
                shift(&mut log, Some(0), 0, -47);
                shift(&mut log, Some(1), 1, 0);
            }
            "large forward jump" => shift(&mut log, None, 1_000_000, 1_000_000),
            "same identity across stages" => shift(&mut log, Some(0), -6200, 0),
            "same PID in stage" => {
                shift(&mut log, Some(1), 0, -3);
                for e in log.iter_mut().filter(|e| e.job == 1) {
                    if let Action::Read { value, .. } = &mut e.action {
                        match value {
                            Observation::Identified(proof) => proof.decoder.stat.pid -= 2,
                            Observation::Tick(s) => s.stat.pid -= 2,
                            _ => {}
                        }
                    }
                }
            }
            _ => unreachable!(),
        }
        let result = inspect(&p, &digest, decode(&meta)?, &log);
        if let Some(reason) = rejection {
            let err = result.unwrap_err();
            assert!(err.to_string().contains(reason), "{kind}: {err}");
        } else {
            let v = result?;
            assert_eq!(v["complete"], true, "{kind}");
            let workers = &v["stages"][2]["workers"];
            assert_eq!(workers["load_confirmed"], true);
            assert_eq!(
                workers["jobs"][0]["pid"],
                v["stages"][1]["workers"]["jobs"][0]["pid"]
            );
            assert_ne!(
                workers["jobs"][0]["start_ticks"],
                v["stages"][1]["workers"]["jobs"][0]["start_ticks"]
            );
        }
    }
    println!(
        "AC6-7 re-sealed 5 reversed births, short stage gap, duplicate identities rejected. Same-tick CLIs, overlapping decoders, forward jump and later PID reuse accepted"
    );
    Ok(())
}

#[test]
fn resealed_submission_and_read_boundaries() -> Result<()> {
    let temp = temporary()?;
    let (p, digest, _) = fixture(temp.path(), false)?;
    let meta = read(&p.root.join("sealed.json"))?;
    let mut original = lines::<Event>(&read(&p.root.join("2.workers"))?)?;
    // Leave ample slack from the preceding stage to isolate each boundary.
    shift(&mut original, None, 1000, 1000);
    for (kind, possible) in [
        ("under tick", true),
        ("whole tick", false),
        ("one more tick", true),
        ("999 ticks", true),
        ("998 ticks", false),
        ("first decoder stronger", false),
        ("one ns later read end", true),
    ] {
        let mut log = original.clone();
        match kind {
            "under tick" | "whole tick" | "one more tick" => {
                // First launch confirmed at +2 ms, second submitted at
                // +12 ms minus one ns or exactly +12 ms. Both due at B.
                let at = B + 12 * MS - u64::from(kind == "under tick");
                log[2].at = at;
                log[3].at = at + MS;
                if kind == "one more tick" {
                    shift(&mut log, Some(1), 1, 0);
                }
            }
            "999 ticks" | "998 ticks" => {
                for i in [0, 1] {
                    shift(&mut log, Some(i), 0, -7);
                }
                shift(&mut log, Some(2), if possible { -1 } else { -2 }, 0);
            }
            _ => {
                // The two first reads end at 471 and 473 ms. Until the
                // next Submit at 10001 ms they imply 953 and 952 ticks.
                shift(&mut log, Some(2), -1, 0);
                if kind == "one ns later read end" {
                    assert_eq!(log[4].at, B + 471 * MS);
                    log[4].at += 1;
                }
            }
        }
        let result = inspect(&p, &digest, decode(&meta)?, &log);
        if possible {
            assert_eq!(result?["complete"], true, "{kind}");
        } else {
            let err = result.unwrap_err();
            assert!(err.to_string().contains(ORDER), "{kind}: {err}");
        }
    }
    println!(
        "AC6-7 re-sealed 9999999/10000000 ns and 998/999 ticks, nonadjacent decoder and read-end boundary"
    );
    Ok(())
}

#[test]
fn late_adoption_uses_original_wait_bound() -> Result<()> {
    let child = Stat {
        pid: 51,
        parent: 11,
        group: 50,
        start: 120,
        state: 'Z',
        user: 5,
        system: 2,
    };
    let mut owner = process::ReapedCli {
        submitted: MS,
        waited: 500 * MS,
        start_ticks: Some(100),
        last_decoder: None,
    };
    // The child is learned last. The original parent was already reaped
    // when the next process was submitted exactly one tick later.
    for (ticks, possible) in [(120, false), (121, true)] {
        let mut history = BirthHistory::default();
        history.record(
            100,
            Birth {
                pid: 80,
                ticks,
                submitted: 510 * MS,
                confirmed: 511 * MS,
            },
        )?;
        assert_eq!(
            owner.check_adopted(&child, 100, &mut history).is_ok(),
            possible
        );
    }
    let mut history = BirthHistory::default();
    history.record(100, Birth::from_stat(&child, MS, 400 * MS))?;
    owner.last_decoder = Some(Stat {
        parent: child.group,
        state: 'R',
        ..child.clone()
    });
    owner.check_adopted(&child, 100, &mut history)?;
    for damaged in [
        Stat {
            user: 4,
            ..child.clone()
        },
        Stat {
            system: 1,
            ..child.clone()
        },
        Stat {
            start: 121,
            ..child.clone()
        },
        Stat {
            group: 80,
            ..child.clone()
        },
        Stat { pid: 55, ..child },
    ] {
        assert!(owner.check_adopted(&damaged, 100, &mut history).is_err());
    }
    println!(
        "AC6-7 first observation after wait uses the original parent interval, known adoption preserves identity and CPU counters"
    );
    Ok(())
}

#[test]
fn resealed_first_seen_on_adoption() -> Result<()> {
    let temp = temporary()?;
    let (p, digest, _) = fixture(temp.path(), false)?;
    let meta = read(&p.root.join("sealed.json"))?;
    let original = lines::<Event>(&read(&p.root.join("2.workers"))?)?;
    let stage = &plan::stages()?[2];
    let cycles = p.root.join("2.cycles");
    let rows = lines::<timing::Row>(&read(&cycles)?)?;
    replace_lines(&cycles, &rows[..4])?;
    fs::write(p.root.join("2.save"), partial_save(stage, 4)?)?;
    for (jobs, start, possible) in [(1, 12499, false), (1, 12500, true), (2, 12500, true)] {
        let mut log = original[..2 * jobs].to_vec();
        if jobs == 1 {
            // A failed CLI stat left the owner tick unknown. The adopted
            // child's start is still constrained by the preceding stage.
            if let Action::Launched { start_ticks, .. } = &mut log[1].action {
                *start_ticks = None;
            }
        } else {
            // The adopted child could have started before the peer CLI.
            shift(&mut log, Some(1), 1, 0);
        }
        stop(&mut log, B, jobs);
        let mut seal: Seal = decode(&meta)?;
        seal.stop.push("stage aborted".into());
        let s = &mut seal.segments[2];
        s.attempts = 4;
        s.end = B + 500 * MS;
        s.abort.push("abnormal recovery".into());
        s.recovery.adopted.push(process::Adopted {
            child: Stat {
                pid: 20_000_001,
                group: 20_000_000,
                parent: std::process::id(),
                start,
                state: 'Z',
                user: 0,
                system: 0,
            },
            killed: true,
            wait_status: libc::SIGKILL,
        });
        let result = inspect(&p, &digest, seal, &log);
        if possible {
            let v = result?;
            assert_eq!(v["complete"], false);
            assert_eq!(v["stages"][2]["workers"]["identified"], 0);
            assert_eq!(v["stages"][2]["workers"]["all_waited"], true);
        } else {
            let err = result.unwrap_err();
            assert!(err.to_string().contains(ORDER), "{err}");
        }
    }
    println!(
        "AC6-7 first observation on recovery: prior-stage bound even with missing CLI start, overlapping peer admitted, no invented samples"
    );
    Ok(())
}
