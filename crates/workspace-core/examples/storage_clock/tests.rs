use super::*;
use state::{Snapshot, clocks, genesis, ms, selecting, settling};
use value_formation::{UNIFORM_WEIGHTS, update_weights};

#[test]
fn diagnostic_has_no_shortening_reordering_or_retry_options() {
    let command = ["storage-clock", "diagnose-commit-waits"];
    assert!(matches!(
        Cli::try_parse_from(command),
        Ok(Cli::DiagnoseCommitWaits)
    ));
    for option in ["--ticks", "--paced", "--mode", "--retry", "--on-first"] {
        assert!(Cli::try_parse_from(command.into_iter().chain([option, "1"])).is_err());
    }
    assert_eq!(waits::TICKS, 3600);
}

#[test]
fn tick_limits_and_boundaries() {
    for end in ["0", "36001", "-1", "4294967296"] {
        assert!(Cli::try_parse_from(["storage-clock", "prove", "--ticks", end]).is_err());
    }
    for end in ["1", "1201", "36000"] {
        let Cli::Prove { paced, ticks } =
            Cli::try_parse_from(["storage-clock", "prove", "--ticks", end]).unwrap()
        else {
            panic!("expected prove");
        };
        assert!(!paced);
        assert_eq!(ticks.to_string(), end);
    }
    let mut count = [0; 3];
    let mut last = [0; 3];
    let mut actions = 0;
    let mut results = 0;
    for t in 0..=36_000 {
        let actual = clocks(t);
        for (i, period) in [1, 10, 600].into_iter().enumerate() {
            let edge = t != 0 && t % period == 0;
            if edge {
                count[i] += 1;
                last[i] = u64::from(t) * 100;
            }
            assert_eq!(
                (
                    actual[i].updated,
                    actual[i].updates,
                    actual[i].last_update_ms
                ),
                (edge, count[i], last[i]),
                "tick {t}, group {i}"
            );
        }
        actions += u32::from(selecting(t));
        results += u32::from(settling(t));
        if [1u32, 10, 200, 600, 1200, 6000, 36000]
            .into_iter()
            .any(|n| n.abs_diff(t) <= 1)
        {
            println!("tick {t} {actual:?}");
        }
        if t == 1201 {
            assert_eq!((actions, results, count), (5, 4, [1201, 120, 2]));
        }
        if t == waits::TICKS {
            assert_eq!((actions, results, count), (12, 12, [3600, 360, 6]));
        }
    }
    assert_eq!((actions, results, count), (120, 120, [36_000, 3600, 60]));
}

// These controls inspect a real initial Workspace and zero Full state. There
// are no test weights, DB credentials or learned forward passes in this suite.
fn birth() -> Result<Snapshot> {
    let mut core = genesis("test")?;
    let (decision, workspace) =
        Sample::observe("test", 0, None)?.transition(None, &mut core, &None)?;
    Ok(Snapshot {
        format: state::FORMAT.into(),
        plan_sha256: sha(b"test"),
        parent_sha256: None,
        tick: 0,
        sim_ms: 0,
        input_sha256: None,
        row: None,
        input24: None,
        clocks: clocks(0),
        latent: Forward::new(Profile::Full, &Device::flex()).save(),
        core,
        decision,
        workspace,
    })
}

#[test]
fn sign_bits_partial_pools_and_clock_resets_are_checked() -> Result<()> {
    let old = birth()?;
    audit::held(&old, None)?;
    let mut s = birth()?;
    s.tick = 601;
    s.clocks = clocks(601);
    s.latent.h[0][0] = 0.01;
    s.latent.h[2][511] = -0.;
    assert_eq!(
        audit::held(&s, Some(&old)).unwrap_err().to_string(),
        "latent hold"
    );
    s.latent.h[2][511] = 0.;
    assert_eq!(
        audit::held(&s, Some(&old)).unwrap_err().to_string(),
        "bad pool state"
    );
    s.clocks[2].last_update_ms = 0;
    assert_eq!(
        audit::held(&s, Some(&old)).unwrap_err().to_string(),
        "latent clock"
    );
    Ok(())
}

#[test]
fn rehashed_but_unrelated_source_and_slot_are_rejected() -> Result<()> {
    let mut s = birth()?;
    let verify = |s: &Snapshot| -> Result<()> {
        let bytes = postcard::to_allocvec(s)?;
        audit::Audit::default().visit("test", &sha(b"test"), 0, &bytes, None, &sha(&bytes))
    };
    verify(&s)?;
    s.workspace.source.body.energy += 1;
    assert!(format!("{:#}", verify(&s).unwrap_err()).contains("workspace source mismatch"));
    s.workspace.source.body.energy -= 1;
    s.workspace.passes[1].slots[0].provenance = "observed".into();
    assert!(format!("{:#}", verify(&s).unwrap_err()).contains("slot binding"));
    Ok(())
}

#[test]
fn receipt_and_prediction_have_distinct_lifetimes() -> Result<()> {
    let s = birth()?;
    let mut core = s.core;
    let first = Sample::observe("test", 1, Some(&s.workspace))?;
    let row = first.row().unwrap();
    assert!(row.future.iter().all(|f| f.observed.is_none()));
    assert_eq!(row.input.nutrition, Some(500));
    let (_, selected) = first.transition(
        Some(&s.workspace),
        &mut core,
        &first.payload()?.as_deref().map(sha),
    )?;
    assert!(Sample::observe("test", 3, Some(&selected)).is_err());
    let second = Sample::observe("test", 2, Some(&selected))?;
    let pin = sha(&second.payload()?.unwrap());
    let (_, settled) = second.transition(Some(&selected), &mut core, &Some(pin.clone()))?;
    audit::workspace(&settled, Some(&selected), 2)?;
    assert!(Sample::observe("test", 2, Some(&settled)).is_err());
    let entry = &core.ledger().record_journal()[0];
    assert_eq!(
        entry.record.measurements[0].as_ref().unwrap().evidence_ref,
        pin
    );
    assert_eq!(
        entry.record.milestone_id,
        selected.source.open.clone().map(|i| i.message_id)
    );
    assert_eq!(entry.received_sim_ms, 200);
    let mut altered = settled;
    altered.pending.as_mut().unwrap().receipt = None;
    assert_eq!(
        audit::workspace(&altered, Some(&selected), 2)
            .unwrap_err()
            .to_string(),
        "pending mismatch"
    );
    Ok(())
}

#[test]
fn twentieth_result_waits_for_the_six_hundred_second_gate() -> Result<()> {
    assert!(update_weights(UNIFORM_WEIGHTS, [0.; 8], 19, 0, 600_000)?.is_none());
    let s = birth()?;
    let mut core = s.core;
    let mut previous = s.workspace;
    for t in 1..=6001 {
        let sample = Sample::observe("test", t, Some(&previous))?;
        let input = sample.payload()?.as_deref().map(sha);
        let (_, next) = sample.transition(Some(&previous), &mut core, &input)?;
        let value = core.ledger().state();
        assert_eq!(core.revision(), u64::from(t));
        assert_eq!(value.last_commit_sim_ms, ms(t));
        assert_eq!(
            value.total_unique_credited_outcomes,
            u64::from((t + 298) / 300)
        );
        assert_eq!(value.weight_update_count, u64::from(t >= 6000));
        if matches!(t, 5701 | 5702 | 5999 | 6000 | 6001) {
            println!(
                "tick {t}, credits {}, updates {}",
                value.total_unique_credited_outcomes, value.weight_update_count
            );
        }
        previous = next;
    }
    let step = &core.ledger().weight_journal()[0];
    assert_eq!(
        (step.sim_ms, step.consumed_outcomes, step.credit_cursor),
        (600_000, 20, 20)
    );
    assert_ne!(step.update.after, UNIFORM_WEIGHTS);
    Ok(())
}
