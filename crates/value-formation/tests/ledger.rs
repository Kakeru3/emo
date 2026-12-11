use std::collections::BTreeSet;
use value_formation::UNIFORM_WEIGHTS;
use value_formation::ledger::*;

fn events(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|id| (*id).to_owned()).collect()
}
fn method(id: &str) -> Method {
    Method {
        id: id.into(),
        version: "v1".into(),
        normalization_version: "norm1".into(),
    }
}
fn scope() -> Scope {
    Scope {
        instance: "i1".into(),
        branch: "b1".into(),
    }
}
fn ledger(start: u64) -> CreditLedger {
    let methods = std::array::from_fn(|_| BTreeSet::from([method("delta"), method("predicate")]));
    CreditLedger::new(scope(), start, methods).unwrap()
}
fn measured(value: f64, confidence: f64, source: &[&str]) -> AxisMeasurement {
    AxisMeasurement {
        method: method("delta"),
        source_events: events(source),
        evidence_ref: "evidence:observations".into(),
        value,
        confidence,
    }
}
fn record(id: &str, outcome: &str, axis: usize, m: AxisMeasurement) -> Outcome {
    let mut r = Outcome {
        scope: scope(),
        record_id: id.into(),
        outcome_id: outcome.into(),
        milestone_id: None,
        measured_at_sim_ms: 0,
        status: Status::Confirmed,
        provenance: Provenance::Observed,
        evidence_provenance: Some(Provenance::Observed),
        event_ids: m.source_events.clone(),
        attribution: Attribution::Grounded {
            basis: AttributionBasis::BodyChange,
            target_ref: "body:agent".into(),
            contract_ref: "contract:body-delta".into(),
            causal_events: m.source_events.clone(),
        },
        new_evidence_credit: true,
        measurements: std::array::from_fn(|_| None),
        eligible: [false; 8],
        revision: Revision::Original,
    };
    add(&mut r, axis, m);
    r
}
fn add(r: &mut Outcome, axis: usize, m: AxisMeasurement) {
    r.event_ids.extend(m.source_events.iter().cloned());
    r.eligible[axis] = true;
    r.measurements[axis] = Some(m);
}
fn excluded(mut r: Outcome, why: &str) -> Outcome {
    r.attribution = Attribution::Excluded { reason: why.into() };
    r.new_evidence_credit = false;
    r.eligible = [false; 8];
    for m in r.measurements.iter_mut().flatten() {
        m.confidence = 0.0;
    }
    r
}
fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-14);
}
fn batch(from: usize, len: usize, value: f64) -> Vec<Outcome> {
    (from..from + len)
        .map(|i| {
            record(
                &format!("r{i}"),
                &format!("o{i}"),
                0,
                measured(value, 1., &[&format!("e{i}")]),
            )
        })
        .collect()
}

#[test]
fn repeated_alias_and_late_axis_credit_once() {
    let mut l = ledger(0);
    assert_eq!(l.state().empirical_status(), EmpiricalStatus::Uncalibrated);
    let a = measured(-0.8, 1., &["e1", "e2"]);
    let first = record("first", "o1", 0, a);
    let mut records = vec![first];
    for i in 0..100 {
        records.push(record(
            &format!("alias{i}"),
            "o2",
            0,
            measured(-0.8, 1., &["e2", "e1", "e1"]),
        ));
    }
    l.commit(10, &records).unwrap();
    let late = record("late", "o2", 4, measured(0.4, 0.5, &["e3"]));
    l.commit(12, std::slice::from_ref(&late)).unwrap();
    let snapshot = l.clone();
    l.commit(12, &[late]).unwrap();
    assert_eq!(l, snapshot);
    assert_eq!(
        l.state().empirical_status(),
        EmpiricalStatus::GroundedHistory
    );
    close(l.state().history_salience[0], 0.04);
    close(l.state().history_salience[4], 0.01);
    assert_eq!(
        l.state().observed_axis_mask(),
        [true, false, false, false, true, false, false, false]
    );
    assert_eq!(l.state().axis_evidence_counts, [1, 0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(l.state().total_unique_credited_outcomes, 1);
    assert_eq!(l.state().confirmed_outcome_count_since_update, 1);
    assert_eq!(
        l.record_journal().last().unwrap().canonical.as_deref(),
        Some("o1")
    );
    assert_eq!(
        l.record_journal()[9].decisions[0],
        AxisDecision::AlreadyCredited
    );
}

#[test]
fn combines_alias_and_late_axis_in_either_order_and_rolls_back_conflicts() {
    for (a, b) in [(0, 4), (4, 0)] {
        let mut l = ledger(0);
        let m = measured(-0.8, 1., &["ea"]);
        let mut combined = record("combined", "alias", b, measured(0.4, 0.5, &["eb"]));
        add(&mut combined, a, m.clone());
        l.commit(10, &[record("first", "o1", a, m.clone()), combined])
            .unwrap();
        assert_eq!(l.state().total_unique_credited_outcomes, 1);
        close(l.state().history_salience[b], 0.01);
        l.commit(
            11,
            &[record("independent", "o3", b, measured(0.9, 1., &["ec"]))],
        )
        .unwrap();
        let snapshot = l.clone();
        let mut collision = record("collision", "unknown", a, m);
        add(&mut collision, b, measured(0.9, 1., &["ec"]));
        add(&mut collision, 7, measured(1., 1., &["ed"]));
        let preceding = record("preceding", "o4", 6, measured(1., 1., &["e4"]));
        assert_eq!(
            l.commit(12, &[preceding, collision]),
            Err(LedgerError::CanonicalConflict)
        );
        assert_eq!(l, snapshot);
    }
}

#[test]
fn corrections_and_retractions_preserve_consumed_keys_and_original_observations() {
    let mut l = ledger(0);
    let original = record("original", "o1", 0, measured(-0.8, 1., &["ea"]));
    let mut corrected = record("correct", "alias", 0, measured(-0.3, 1., &["ec"]));
    corrected.measurements[0].as_mut().unwrap().method = method("predicate");
    corrected.revision = Revision::Correction {
        record_id: "original".into(),
        axis: 0,
        reason: "revised inputs".into(),
    };
    let mut retracted = excluded(
        record("retract", "alias", 0, measured(-0.3, 1., &["er"])),
        "retracted",
    );
    retracted.revision = Revision::Retraction {
        record_id: "correct".into(),
        axis: 0,
        reason: "review".into(),
    };
    l.commit(10, &[original.clone(), corrected.clone(), retracted])
        .unwrap();
    corrected.record_id = "repeat".into();
    corrected.outcome_id = "alias2".into();
    corrected.revision = Revision::Original;
    l.commit(
        20,
        &[
            corrected,
            record("repeat2", "alias3", 0, measured(1., 1., &["er"])),
        ],
    )
    .unwrap();
    assert_eq!(l.state().axis_evidence_counts[0], 1);
    close(l.state().history_salience[0], 0.04);
    assert_eq!(l.record_journal()[0].record, original);
    assert_eq!(l.record_journal()[2].decisions[0], AxisDecision::Retracted);
    assert_eq!(l.record_journal()[4].canonical.as_deref(), Some("o1"));
    l.commit(21, &[record("new", "other", 1, measured(1., 1., &["ea"]))])
        .unwrap();
    assert_eq!(l.state().total_unique_credited_outcomes, 2);
}

#[test]
fn exclusions_replay_and_zero_confidence_never_reserve_new_outcomes() {
    let mut l = ledger(0);
    let r = record("base", "o1", 0, measured(-0.8, 1., &["body"]));
    let e = excluded(r.clone(), "unresolved attribution to nearby person");
    let mut records = vec![e];
    for (i, (status, source)) in [
        (Status::Unknown, Provenance::Recalled),
        (Status::Censored, Provenance::Simulated),
        (Status::Unknown, Provenance::Annotation),
        (Status::Unknown, Provenance::SelfReport),
    ]
    .into_iter()
    .enumerate()
    {
        let mut withheld = excluded(r.clone(), "unobserved");
        withheld.record_id = format!("excluded{i}");
        withheld.status = status;
        withheld.provenance = source;
        withheld.evidence_provenance = None;
        withheld.measurements = std::array::from_fn(|_| None);
        records.push(withheld);
    }
    let mut replay = r.clone();
    replay.record_id = "replay".into();
    replay.new_evidence_credit = false;
    records.push(replay);
    records.push(record("zero", "o1", 0, measured(1., 0., &["body"])));
    l.commit(10, &records).unwrap();
    assert_eq!(l.state().total_unique_credited_outcomes, 0);
    assert!(l.record_journal().iter().all(|e| e.canonical.is_none()));
    let mut actual = r;
    actual.record_id = "actual".into();
    actual.outcome_id = "real".into();
    l.commit(11, &[actual]).unwrap();
    assert_eq!(l.state().total_unique_credited_outcomes, 1);
    assert_eq!(
        l.record_journal().last().unwrap().canonical.as_deref(),
        Some("real")
    );
}

#[test]
fn invalid_records_revert_entire_batch_including_time_and_journals() {
    let mut l = ledger(5);
    let base = record("r1", "o1", 0, measured(0.1, 1., &["e"]));
    l.commit(6, std::slice::from_ref(&base)).unwrap();
    let mut fresh = record("r2", "o2", 1, measured(-0.8, 1., &["other"]));
    fresh.measured_at_sim_ms = 1;
    let mut bad = Vec::new();
    for p in [
        Provenance::Inferred,
        Provenance::Recalled,
        Provenance::SelfReport,
        Provenance::Annotation,
        Provenance::Simulated,
    ] {
        let mut r = base.clone();
        r.provenance = p;
        bad.push(r);
    }
    let mut r = base.clone();
    r.evidence_provenance = None;
    bad.push(r);
    let mut r = base.clone();
    r.event_ids.clear();
    bad.push(r);
    let mut r = base.clone();
    r.eligible[6] = true;
    bad.push(r);
    let mut r = base.clone();
    r.scope.branch = "other".into();
    bad.push(r);
    let mut r = base.clone();
    r.measured_at_sim_ms = 100;
    bad.push(r);
    let mut r = base.clone();
    r.measurements[0].as_mut().unwrap().method = method("unregistered");
    bad.push(r);
    let mut r = base.clone();
    r.measurements[0].as_mut().unwrap().value = f64::NAN;
    bad.push(r);
    let mut r = base.clone();
    r.measurements[0].as_mut().unwrap().confidence = 1.01;
    bad.push(r);
    let mut r = base.clone();
    r.measurements[0].as_mut().unwrap().evidence_ref.clear();
    bad.push(r);
    for mut invalid in bad {
        invalid.record_id = "invalid".into();
        let snapshot = l.clone();
        assert!(l.commit(7, &[fresh.clone(), invalid]).is_err());
        assert_eq!(l, snapshot);
    }
    let mut conflict = base.clone();
    conflict.measurements[0].as_mut().unwrap().value = 0.75;
    assert_eq!(
        l.commit(7, &[conflict]),
        Err(LedgerError::RecordConflict("r1".into()))
    );
    assert_eq!(l.commit(5, &[]), Err(LedgerError::ClockRegression));
    l.commit(7, &[fresh]).unwrap();
    assert_eq!(l.state().total_unique_credited_outcomes, 2);
}

#[test]
fn consumes_gate_once_after_empty_time_advance_even_at_zero_distance() {
    let mut l = ledger(100000);
    let old = batch(0, 20, 0.);
    l.commit(699999, &old).unwrap();
    assert_eq!(l.state().weight_update_count, 0);
    assert_eq!(l.state().confirmed_outcome_count_since_update, 20);
    let mut replay = l.clone();
    l.commit(700000, &[]).unwrap();
    replay.commit(700000, &[]).unwrap();
    assert_eq!(l, replay);
    let first = &l.weight_journal()[0];
    assert_eq!(first.consumed_outcomes, 20);
    assert_eq!(first.credit_cursor, 20);
    assert_eq!(first.sim_ms, 700000);
    assert_eq!(first.update.before, UNIFORM_WEIGHTS);
    assert_eq!(first.update.after, UNIFORM_WEIGHTS);
    assert_eq!(first.update.step_fraction, 0.);
    l.commit(700001, &old).unwrap();
    l.commit(
        700001,
        &[record("late", "o1", 3, measured(1., 1., &["late"]))],
    )
    .unwrap();
    assert_eq!(l.state().confirmed_outcome_count_since_update, 0);
    assert_eq!(l.state().total_unique_credited_outcomes, 20);
    l.commit(1300000, &batch(20, 19, 1.)).unwrap();
    assert_eq!(l.state().weight_update_count, 1);
    l.commit(1300000, &batch(39, 1, 1.)).unwrap();
    assert_eq!(l.state().weight_update_count, 2);
    assert_eq!(l.weight_journal()[1].consumed_outcomes, 20);
    assert!(l.state().learned_weights[0] > UNIFORM_WEIGHTS[0]);
    assert_eq!(l.state().total_unique_credited_outcomes, 40);
}

#[test]
fn fork_inherits_consumed_keys_and_isolates_new_experience() {
    let mut parent = ledger(0);
    parent.commit(1, &batch(0, 1, 0.5)).unwrap();
    let original = parent.clone();
    let mut child = parent.fork("child".into()).unwrap();
    let mut duplicate = record("dup", "dup", 0, measured(0.5, 1., &["e0"]));
    assert_eq!(
        child.commit(2, std::slice::from_ref(&duplicate)),
        Err(LedgerError::ScopeMismatch)
    );
    duplicate.scope.branch = "child".into();
    let mut fresh = record("fresh", "o1", 1, measured(1., 1., &["e1"]));
    fresh.scope.branch = "child".into();
    child.commit(2, &[duplicate, fresh]).unwrap();
    assert_eq!(child.state().total_unique_credited_outcomes, 2);
    assert_eq!(parent, original);
    assert_eq!(parent.state().total_unique_credited_outcomes, 1);
}

#[test]
fn first_credit_via_an_alternate_revision_binds_original_id_in_both_orders() {
    for correction_first in [true, false] {
        let mut l = ledger(0);
        let initial = excluded(
            record("initial", "original", 0, measured(0.8, 1., &["initial"])),
            "unresolved",
        );
        l.commit(1, &[initial]).unwrap();
        let mut pending = excluded(
            record("pending", "interim", 0, measured(0.8, 1., &["pending"])),
            "unresolved",
        );
        pending.revision = Revision::Correction {
            record_id: "initial".into(),
            axis: 0,
            reason: "verification pending".into(),
        };
        l.commit(2, &[pending]).unwrap();
        assert_eq!(l.state().total_unique_credited_outcomes, 0);
        assert!(l.record_journal().iter().all(|r| r.canonical.is_none()));
        let mut correction = record("verified", "new", 0, measured(0.8, 1., &["verified"]));
        correction.revision = Revision::Correction {
            record_id: "pending".into(),
            axis: 0,
            reason: "verified".into(),
        };
        let late = record("late", "original", 5, measured(-0.5, 1., &["new-axis"]));
        let batch = if correction_first {
            [correction, late]
        } else {
            [late, correction]
        };
        l.commit(3, &batch).unwrap();
        assert_eq!(l.state().axis_evidence_counts, [1, 0, 0, 0, 0, 1, 0, 0]);
        assert_eq!(l.state().total_unique_credited_outcomes, 1);
        assert_eq!(l.state().confirmed_outcome_count_since_update, 1);
        assert!(
            l.record_journal()[2..]
                .iter()
                .all(|r| r.canonical.as_deref() == Some("original"))
        );
    }
}

#[test]
fn grounded_replay_binds_alias_without_recording_unconsumed_measurements() {
    let mut l = ledger(0);
    l.commit(
        1,
        &[record("first", "original", 0, measured(0.8, 1., &["e0"]))],
    )
    .unwrap();
    let mut replay = record("replay", "alternate", 0, measured(0.8, 1., &["e0"]));
    add(&mut replay, 2, measured(1., 1., &["uncredited"]));
    replay.new_evidence_credit = false;
    l.commit(2, &[replay]).unwrap();
    assert_eq!(l.state().axis_evidence_counts, [1, 0, 0, 0, 0, 0, 0, 0]);
    l.commit(
        3,
        &[record("late", "alternate", 1, measured(0.5, 1., &["e1"]))],
    )
    .unwrap();
    assert_eq!(l.state().axis_evidence_counts, [1, 1, 0, 0, 0, 0, 0, 0]);
    assert_eq!(l.state().total_unique_credited_outcomes, 1);
    assert_eq!(l.state().confirmed_outcome_count_since_update, 1);
    assert_eq!(l.record_journal()[2].canonical.as_deref(), Some("original"));
    l.commit(
        4,
        &[record(
            "independent",
            "third",
            2,
            measured(1., 1., &["uncredited"]),
        )],
    )
    .unwrap();
    assert_eq!(l.state().total_unique_credited_outcomes, 2);
}

#[test]
fn ungrounded_or_zero_confidence_replay_cannot_bind_an_unrelated_outcome_name() {
    for grounded in [true, false] {
        let mut l = ledger(0);
        l.commit(
            1,
            &[record("first", "original", 0, measured(0.8, 1., &["e0"]))],
        )
        .unwrap();
        let template = record("replay", "separate", 0, measured(0.8, 0., &["e0"]));
        let mut replay = if grounded {
            template
        } else {
            excluded(template, "unresolved")
        };
        replay.new_evidence_credit = false;
        l.commit(2, &[replay]).unwrap();
        assert_eq!(l.record_journal()[1].canonical, None);
        l.commit(
            3,
            &[record("new", "separate", 1, measured(0.5, 1., &["e1"]))],
        )
        .unwrap();
        assert_eq!(l.state().total_unique_credited_outcomes, 2);
        assert_eq!(l.record_journal()[2].canonical.as_deref(), Some("separate"));
    }
}

#[test]
fn no_credit_correction_registers_only_the_verified_previously_consumed_axis() {
    for approved in [true, false] {
        let mut l = ledger(0);
        l.commit(
            1,
            &[record("first", "original", 0, measured(-0.8, 1., &["e0"]))],
        )
        .unwrap();
        let conf = if approved { 1. } else { 0. };
        let mut correction = record(
            "amendment",
            "linked",
            0,
            measured(0.2, conf, &["corrected-e"]),
        );
        correction.revision = Revision::Correction {
            record_id: "first".into(),
            axis: 0,
            reason: "revised evidence".into(),
        };
        correction.new_evidence_credit = false;
        add(&mut correction, 3, measured(0.3, 1., &["unrelated"]));
        l.commit(2, &[correction]).unwrap();
        assert_eq!(l.state().axis_evidence_counts, [1, 0, 0, 0, 0, 0, 0, 0]);
        close(l.state().history_salience[0], 0.04);
        l.commit(
            3,
            &[record(
                "retry",
                "other",
                0,
                measured(0.2, 1., &["corrected-e"]),
            )],
        )
        .unwrap();
        assert_eq!(
            l.state().total_unique_credited_outcomes,
            if approved { 1 } else { 2 }
        );
        l.commit(
            4,
            &[record("new", "new", 3, measured(0.3, 1., &["unrelated"]))],
        )
        .unwrap();
        assert_eq!(
            l.state().total_unique_credited_outcomes,
            if approved { 2 } else { 3 }
        );
    }
}

#[test]
fn replacements_use_the_final_owner_from_names_ancestry_and_other_measured_axes() {
    // incoming, ancestor and a different measured axis independently identify the owner.
    for owner_source in ["incoming", "ancestor", "axis", "unknown", "conflicting"] {
        for quality in ["verified", "zero", "excluded"] {
            let mut l = ledger(0);
            let mut known = record("known", "o1", 0, measured(-0.8, 1., &["e0"]));
            add(&mut known, 5, measured(0.1, 1., &["match"]));
            let ancestor = if owner_source == "ancestor" {
                "o1"
            } else {
                "pending"
            };
            let pending = excluded(
                record("pending", ancestor, 0, measured(1., 0., &["pending"])),
                "withheld",
            );
            l.commit(1, &[known, pending]).unwrap();
            let incoming = match owner_source {
                "incoming" => "o1",
                "conflicting" => "o2",
                _ => "fresh",
            };
            if owner_source == "conflicting" {
                l.commit(
                    1,
                    &[record(
                        "second",
                        "o2",
                        3,
                        measured(0.3, 1., &["other-owner"]),
                    )],
                )
                .unwrap();
            }
            let mut fix = record(
                "fix",
                incoming,
                0,
                measured(1., if quality == "zero" { 0. } else { 1. }, &["replace"]),
            );
            if matches!(owner_source, "axis" | "conflicting") {
                add(&mut fix, 5, measured(0.1, 1., &["match"]));
            }
            if quality == "excluded" {
                fix = excluded(fix, "unresolved");
            }
            fix.new_evidence_credit = false;
            fix.revision = Revision::Correction {
                record_id: "pending".into(),
                axis: 0,
                reason: "reviewed".into(),
            };
            let before = l.clone();
            if owner_source == "conflicting" && quality != "excluded" {
                assert_eq!(l.commit(2, &[fix]), Err(LedgerError::CanonicalConflict));
                assert_eq!(l, before);
                continue;
            }
            l.commit(2, &[fix]).unwrap();
            assert_eq!(
                l.state().axis_evidence_counts,
                before.state().axis_evidence_counts
            );
            l.commit(
                3,
                &[record("probe", "probe", 0, measured(1., 1., &["replace"]))],
            )
            .unwrap();
            let replacement_known = quality == "verified" && owner_source != "unknown";
            assert_eq!(
                l.state().axis_evidence_counts[0],
                if replacement_known { 1 } else { 2 },
                "{owner_source} {quality}"
            );
            assert_eq!(
                l.state().total_unique_credited_outcomes,
                before.state().total_unique_credited_outcomes + u64::from(!replacement_known)
            );
        }
    }
}
