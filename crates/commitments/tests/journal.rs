use commitments::*;
use serde_json::{Value, json};
use std::process::Command;

const FILE: &[u8] = include_bytes!("../examples/delivery.json");

fn archive() -> Value {
    serde_json::from_slice(FILE).unwrap()
}
fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}
fn prefix(n: usize) -> Journal {
    let mut data = archive();
    data["receipts"].as_array_mut().unwrap().truncate(n);
    Journal::restore(&serde_json::to_vec(&data).unwrap()).unwrap()
}
fn row(i: usize) -> Receipt {
    serde_json::from_value(archive()["receipts"][i - 1].clone()).unwrap()
}
fn clock(t: u64) -> Clock {
    Clock {
        world_ms: t,
        ai_ms: t / 2,
    }
}
fn derived(mut r: Receipt, event: &str, revision: u64, occurred: u64, received: u64) -> Receipt {
    r.event.event_id = id(event);
    r.event.evidence_ref = id(&format!("e.{event}"));
    r.revision = revision;
    r.event.occurred = clock(occurred);
    r.received = clock(received);
    r
}
fn check_reject(j: &mut Journal, r: Receipt) {
    let bytes = j.save().unwrap();
    assert!(j.append(r).is_err());
    assert_eq!(j.save().unwrap(), bytes);
}
fn state(j: &Journal) -> View {
    j.at_revision(j.head()).unwrap()
}

#[test]
fn consent_is_scoped_and_the_detour_keeps_its_original_read() {
    let j = Journal::restore(FILE).unwrap();
    let old = j.at_revision(6).unwrap();
    assert_eq!(old.current_status, Some(Status::Active));
    assert_eq!(old.state.versions.len(), 1);
    let d = &old.state.decisions[0];
    assert_eq!(d.selected_action, id("detour"));
    assert_eq!(d.terms.deadline.due_ms, 1000);
    assert_eq!(d.candidates[2].predicted_completion_ms, Some(1200));
    assert_eq!(
        old.state.proposals[&id("ask")].status,
        ProposalStatus::Awaiting
    );
    let learned = j.at_revision(7).unwrap();
    let amended = &learned.state.versions[1];
    assert_eq!(amended.terms.deadline.due_ms, 1400);
    assert_eq!(amended.effective_at, Some(clock(850)));
    assert_eq!(amended.known_at_revision, 7);
    assert_eq!(amended.agreement_event_ids.len(), 4);
    assert_eq!(learned.current_status, Some(Status::Active));
    assert_eq!(learned.state.decisions[0], *d);
    assert_eq!(state(&j).current_status, Some(Status::Fulfilled));
    let restored = Journal::restore(&j.save().unwrap()).unwrap();
    for i in 0..=j.head() {
        assert_eq!(restored.at_revision(i).unwrap(), j.at_revision(i).unwrap());
    }
}

#[test]
fn exact_party_terms_proposal_and_provenance_are_required() {
    let mut j = prefix(6);
    for (field, value) in [
        ("/event/actor", json!("observer")),
        ("/event/origin", json!("own_send_receipt")),
        ("/event/action/base_revision", json!(2)),
        ("/event/action/change/terms/deadline/due_ms", json!(1401)),
        ("/event/action/change", json!({"type":"cancel"})),
        ("/event/action/proposal_event", json!("different")),
        ("/event/scope/commitment_id", json!("other")),
        ("/event/scope/branch_id", json!("other")),
        ("/event/scope/world_epoch", json!(3)),
        ("/event/scope/world_boot_id", json!("other")),
    ] {
        let mut wrong = archive()["receipts"][6].clone();
        *wrong.pointer_mut(field).unwrap() = value;
        check_reject(&mut j, serde_json::from_value(wrong).unwrap());
    }
    let mut own = derived(row(4), "second.self", 7, 870, 1050);
    assert_eq!(j.append(own.clone()).unwrap(), Append::Recorded);
    assert_eq!(state(&j).state.versions.len(), 1);
    own.event.actor = id("lee");
    own.event.event_id = id("fake");
    own.revision = 8;
    check_reject(&mut j, own);
    let mut genuine = row(7);
    genuine.revision = 8;
    j.append(genuine).unwrap();
    assert_eq!(state(&j).state.versions.len(), 2);
}

#[test]
fn explicit_refusal_and_cancellation_are_distinct_from_missing_reply() {
    let mut j = prefix(5);
    let mut refusal = row(7);
    let Action::Respond { vote, .. } = &mut refusal.event.action else {
        panic!()
    };
    *vote = Vote::Decline;
    j.append(refusal).unwrap();
    let refused = state(&j);
    assert_eq!(refused.current_status, Some(Status::Unknown));
    assert_eq!(
        refused.state.proposals[&id("ask")].status,
        ProposalStatus::Declined
    );
    assert_eq!(refused.state.versions.len(), 1);

    let mut cancellation = archive();
    let rows = cancellation["receipts"].as_array_mut().unwrap();
    rows.truncate(7);
    for i in [2, 3, 4, 6] {
        rows[i]["event"]["action"]["change"] = json!({"type":"cancel"});
    }
    let j = Journal::restore(&serde_json::to_vec(&cancellation).unwrap()).unwrap();
    assert_eq!(
        j.at_revision(6).unwrap().current_status,
        Some(Status::Active)
    );
    assert_eq!(state(&j).current_status, Some(Status::CancelledByAgreement));
    assert!(state(&j).state.versions[1].findings.is_empty());

    let mut initial = row(2);
    let Action::RespondToOffer { vote, .. } = &mut initial.event.action else {
        panic!()
    };
    *vote = Vote::Decline;
    let mut j = prefix(1);
    j.append(initial).unwrap();
    assert!(state(&j).state.versions.is_empty());
}

#[test]
fn late_delivery_missing_evidence_and_confirmed_miss_remain_separate() {
    let mut j = prefix(6);
    assert_eq!(
        j.view(6, clock(1000)).unwrap().current_status,
        Some(Status::Active)
    );
    assert_eq!(
        j.view(6, clock(1001)).unwrap().current_status,
        Some(Status::Unknown)
    );
    let mut gap = derived(row(8), "no.view", 7, 1004, 1010);
    gap.event.origin = Origin::ObservationGap;
    gap.event.action = Action::Gap {
        terms_revision: 1,
        reason: Gap::Censored,
    };
    j.append(gap).unwrap();
    assert_eq!(state(&j).current_status, Some(Status::Censored));
    let mut miss = derived(row(8), "miss", 8, 1011, 1020);
    miss.event.action = Action::ConfirmMiss {
        terms_revision: 1,
        milestone_id: id("crate.at.porch"),
        feasibility_ref: id("feasible.action"),
        nonfulfilment_ref: id("observed.original.deadline.result"),
    };
    let mut wrong = miss.clone();
    wrong.event.actor = id("pat");
    check_reject(&mut j, wrong);
    j.append(miss).unwrap();
    let mut delivery = derived(row(8), "late.delivery", 9, 1099, 1200);
    if let Action::ObserveMilestone { terms_revision, .. } = &mut delivery.event.action {
        *terms_revision = 1;
    }
    j.append(delivery).unwrap();
    let view = state(&j);
    assert_eq!(view.current_status, Some(Status::MissedConfirmed));
    assert!(matches!(
        &view.state.versions[0].findings[2].1,
        Finding::Delivered { on_time: false, .. }
    ));
    let late_vote = derived(row(7), "late.agreement", 10, 1150, 1300);
    j.append(late_vote).unwrap();
    let view = state(&j);
    assert_eq!(view.state.versions[1].effective_at, Some(clock(1150)));
    assert_eq!(
        view.state.versions[0].status_at(clock(1300)),
        Status::MissedConfirmed
    );
    assert_eq!(
        j.at_revision(8).unwrap().current_status,
        Some(Status::MissedConfirmed)
    );
}

#[test]
fn only_observed_matching_milestone_fulfils_and_time_basis_is_explicit() {
    let mut j = prefix(7);
    for (ptr, v) in [
        ("/event/origin", json!("own_send_receipt")),
        ("/event/action/milestone_id", json!("other")),
        ("/event/actor", json!("pat")),
    ] {
        let mut wrong = archive()["receipts"][7].clone();
        *wrong.pointer_mut(ptr).unwrap() = v;
        check_reject(&mut j, serde_json::from_value(wrong).unwrap());
    }
    let mut data = archive();
    let rows = data["receipts"].as_array_mut().unwrap();
    rows.truncate(2);
    rows[0]["event"]["action"]["offer"]["terms"]["deadline"]["time_basis"] = json!("ai_logical");
    rows[1]["event"]["action"]["terms"]["deadline"]["time_basis"] = json!("ai_logical");
    let j = Journal::restore(&serde_json::to_vec(&data).unwrap()).unwrap();
    assert_eq!(
        j.view(
            2,
            Clock {
                world_ms: 8_000,
                ai_ms: 90
            }
        )
        .unwrap()
        .current_status,
        Some(Status::Active)
    );
}

#[test]
fn malformed_and_replayed_inputs_are_atomic() {
    let mut j = prefix(6);
    let initial = j.save().unwrap();
    let mut retry = row(4);
    retry.revision = 100;
    retry.received = clock(2300);
    assert_eq!(j.append(retry.clone()).unwrap(), Append::Duplicate);
    assert_eq!(j.save().unwrap(), initial);
    retry.event.actor = id("other");
    check_reject(&mut j, retry);
    let mut wrong = row(7);
    wrong.revision = 5;
    check_reject(&mut j, wrong);
    let mut wrong = row(7);
    wrong.received = clock(840);
    check_reject(&mut j, wrong);
    let mut stale = derived(row(6), "old.decision", 8, 1200, 1201);
    j.append(row(7)).unwrap();
    check_reject(&mut j, stale.clone());
    stale.event.occurred = clock(899);
    j.append(stale).unwrap();

    let mut positional = archive();
    positional["receipts"][0]["event"]["occurred"] = json!([100, 50]);
    assert!(Journal::restore(&serde_json::to_vec(&positional).unwrap()).is_err());
    let valid = std::str::from_utf8(FILE).unwrap();
    for broken in [
        valid.replacen("\"format_version\": 1", "\"format_version\": 2", 1),
        valid.replacen(
            "\"world_ms\": 100",
            "\"world_ms\": 100,\"world_ms\": 100",
            1,
        ),
        valid.replacen("\"world_epoch\": 2", "\"world_epoch\": 9007199254740992", 1),
        valid.replacen(
            "\"type\": \"offer\"",
            "\"type\": \"offer\",\"hidden\": true",
            1,
        ),
        valid.replacen("\"due_ms\": 1000", "\"due_ms\": NaN", 1),
    ] {
        assert!(Journal::restore(broken.as_bytes()).is_err());
    }
}

#[test]
fn cli_can_read_historical_revision_and_export_complete_archive() {
    let bin = env!("CARGO_BIN_EXE_commitments");
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/delivery.json");
    let out = Command::new(bin)
        .args(["replay", path, "6"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let view: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(view["state"]["versions"].as_array().unwrap().len(), 1);
    let snapshot = Command::new(bin).args(["snapshot", path]).output().unwrap();
    assert!(snapshot.status.success());
    assert_eq!(Journal::restore(&snapshot.stdout).unwrap().head(), 8);
    assert!(
        !Command::new(bin)
            .args(["replay", path, "99"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn agent_owns_the_promise_and_occurrence_order_can_advance_on_one_clock() {
    let mut s = archive();
    s["receipts"].as_array_mut().unwrap().truncate(1);
    s["receipts"][0]["event"]["action"]["offer"]["promisor"] = "other".into();
    assert!(Journal::restore(&serde_json::to_vec(&s).unwrap()).is_err());
    let raw = include_bytes!("fixtures/pre-change-late-observation.json");
    let data: Value = serde_json::from_slice(raw).unwrap();
    let j = Journal::restore(raw).unwrap();
    let last = data["receipts"].as_array().unwrap().len() - 1;
    assert!(
        j.at_revision(j.head()).unwrap().state.versions[0]
            .findings
            .len()
            > j.at_revision(j.head() - 1).unwrap().state.versions[0]
                .findings
                .len()
    );
    for (world, ai) in [(850, 425), (851, 424), (849, 426)] {
        let mut branch = data.clone();
        branch["receipts"][last]["event"]["occurred"] = json!({"world_ms":world,"ai_ms":ai});
        let replay = Journal::restore(&serde_json::to_vec(&branch).unwrap()).unwrap();
        let v = state(&replay);
        assert!(
            v.state
                .versions
                .iter()
                .all(|version| version.findings.is_empty())
        );
        let unbound = &v.state.versions[0].unbound_findings;
        assert_eq!(unbound.len(), 1);
        assert_eq!(
            unbound[0].2,
            if (world, ai) == (850, 425) {
                UnboundReason::SupersededAtOccurrence
            } else {
                UnboundReason::IncomparableClocks
            }
        );
    }
}

fn evidence(typ: &str, occurred: Clock) -> Receipt {
    let mut r = row(8);
    r.event.event_id = id("measured");
    r.event.evidence_ref = id("measured.ref");
    r.event.occurred = occurred;
    r.event.action = if typ == "miss" {
        Action::ConfirmMiss {
            terms_revision: 1,
            milestone_id: id("crate.at.porch"),
            feasibility_ref: id("feasible"),
            nonfulfilment_ref: id("absent"),
        }
    } else {
        Action::ObserveMilestone {
            terms_revision: 1,
            milestone_id: id("crate.at.porch"),
            action_id: id("carry"),
        }
    };
    r
}

fn two_orders(finding: Receipt, agreement: Receipt) -> Vec<Journal> {
    [[finding.clone(), agreement.clone()], [agreement, finding]]
        .into_iter()
        .map(|pair| {
            let mut journal = prefix(6);
            for (i, mut r) in pair.into_iter().enumerate() {
                r.revision = 7 + i as u64;
                r.received = clock(1100 + 100 * i as u64);
                journal.append(r).unwrap();
            }
            journal
        })
        .collect()
}

#[test]
fn obsolete_delivery_or_miss_has_the_same_disposition_in_both_receipt_orders() {
    for (typ, when, reason, first_status) in [
        (
            "delivery",
            clock(905),
            UnboundReason::SupersededAtOccurrence,
            Status::Fulfilled,
        ),
        (
            "delivery",
            clock(1005),
            UnboundReason::SupersededAtOccurrence,
            Status::Unknown,
        ),
        (
            "delivery",
            clock(850),
            UnboundReason::SupersededAtOccurrence,
            Status::Fulfilled,
        ),
        (
            "delivery",
            Clock {
                world_ms: 849,
                ai_ms: 426,
            },
            UnboundReason::IncomparableClocks,
            Status::Fulfilled,
        ),
        (
            "miss",
            clock(1005),
            UnboundReason::DeadlineSuperseded,
            Status::MissedConfirmed,
        ),
    ] {
        let mut pair = two_orders(evidence(typ, when), row(7));
        assert_eq!(
            pair[0].at_revision(7).unwrap().current_status,
            Some(first_status)
        );
        assert_eq!(
            pair[1].at_revision(7).unwrap().current_terms_revision,
            Some(2)
        );
        for j in &mut pair {
            let view = state(j);
            let crossed = reason == UnboundReason::IncomparableClocks;
            if crossed {
                // D-T04p-02 §3.4: old delivery first is just as admissible
                // as the R4 assumption that the amendment always won.
                assert_eq!(view.current_terms_revision, None);
                assert_eq!(view.current_status, Some(Status::Contested));
                assert_eq!(
                    view.state.proposals[&id("ask")].consent,
                    ProposalStatus::Agreed
                );
                let mut pairs: Vec<_> = view
                    .state
                    .alternatives
                    .iter()
                    .map(|a| {
                        (
                            a.current.clone(),
                            a.current_status,
                            a.findings[&id("measured")],
                            a.precluded_by.get(&id("ask")).cloned(),
                        )
                    })
                    .collect();
                pairs.sort();
                assert_eq!(
                    pairs,
                    [
                        (
                            Some(id("ask")),
                            Some(Status::Active),
                            Some(UnboundReason::SupersededAtOccurrence),
                            None
                        ),
                        (
                            Some(id("offer")),
                            Some(Status::Fulfilled),
                            None,
                            Some(vec![id("measured")])
                        ),
                    ]
                );
            } else {
                assert_eq!(view.current_terms_revision, Some(2));
                assert_eq!(view.current_status, Some(Status::Active));
                assert_eq!(
                    view.state.proposals[&id("ask")].status,
                    ProposalStatus::Agreed
                );
            }
            assert!(view.state.versions.iter().all(|v| v.findings.is_empty()));
            assert_eq!(view.state.versions[0].unbound_findings[0].2, reason);
            assert_eq!(
                view.state.versions[0].unbound_findings[0].0.event_id,
                id("measured")
            );
            assert_eq!(
                view.state.decisions,
                j.at_revision(6).unwrap().state.decisions
            );
            let historical = j.at_revision(7).unwrap();
            let mut decision = derived(row(6), "new.decision", 9, 1250, 1260);
            if let Action::Decide {
                read_revision,
                terms_revision,
                ..
            } = &mut decision.event.action
            {
                *read_revision = 8;
                *terms_revision = 2;
            }
            if crossed {
                check_reject(j, decision.clone());
                if let Action::Decide { terms_revision, .. } = &mut decision.event.action {
                    *terms_revision = 1;
                }
                check_reject(j, decision);
                assert_eq!(state(j), view);
            } else {
                j.append(decision).unwrap();
            }
            j.append(derived(row(8), "new.delivery", 10, 1300, 1300))
                .unwrap();
            if crossed {
                let after = state(j);
                assert_eq!(after.current_terms_revision, None);
                assert!(
                    after
                        .state
                        .alternatives
                        .iter()
                        .all(|a| a.current_status == Some(Status::Fulfilled)
                            && a.findings[&id("new.delivery")].is_none()
                                == (a.current == Some(id("ask"))))
                );
            } else {
                assert_eq!(state(j).current_status, Some(Status::Fulfilled));
            }
            assert_eq!(j.at_revision(7).unwrap(), historical);
            let restarted = Journal::restore(&j.save().unwrap()).unwrap();
            for i in 0..=10 {
                assert_eq!(j.at_revision(i).unwrap(), restarted.at_revision(i).unwrap());
            }
        }
    }
}

#[test]
fn genuine_fulfilment_before_agreement_keeps_the_obligation_closed_in_both_orders() {
    for mut j in two_orders(evidence("delivery", clock(800)), row(7)) {
        let view = state(&j);
        assert_eq!(view.current_terms_revision, Some(1));
        assert_eq!(view.current_status, Some(Status::Fulfilled));
        assert_eq!(
            view.state.versions[1]
                .precluded_by
                .as_ref()
                .unwrap()
                .event_id,
            id("measured")
        );
        assert_eq!(
            view.state.proposals[&id("ask")].status,
            ProposalStatus::Superseded
        );
        assert_eq!(view.state.versions[0].findings.len(), 1);
        for revision in [1, 2] {
            let mut decision = derived(row(6), "invalid.decision", 9, 1250, 1260);
            if let Action::Decide {
                read_revision,
                terms_revision,
                ..
            } = &mut decision.event.action
            {
                *read_revision = 8;
                *terms_revision = revision;
            }
            check_reject(&mut j, decision);
        }
        j.append(derived(row(8), "superseded.delivery", 9, 1300, 1300))
            .unwrap();
        let view = state(&j);
        assert_eq!(view.current_status, Some(Status::Fulfilled));
        assert_eq!(
            view.state.versions[1].unbound_findings[0].2,
            UnboundReason::BaseAlreadyFulfilled
        );
        assert_eq!(
            Journal::restore(&j.save().unwrap())
                .unwrap()
                .at_revision(9)
                .unwrap(),
            view
        );
    }
}

#[test]
fn contradiction_on_effective_terms_cannot_damage_the_current_projection() {
    for (first, second) in [("miss", "delivery"), ("delivery", "miss")] {
        let mut j = prefix(6);
        let make = |typ: &str, rev: u64| {
            let when = if typ == "miss" { 1005 } else { 905 };
            derived(evidence(typ, clock(when)), typ, rev, when, 1100 + rev)
        };
        j.append(make(first, 7)).unwrap();
        let prior = state(&j);
        check_reject(&mut j, make(second, 8));
        assert_eq!(state(&j), prior);
    }
}

fn supply(j: &mut Journal, mut r: Receipt) {
    r.revision = j.head() + 1;
    r.received = clock(2000 + r.revision * 10);
    j.append(r).unwrap();
}

fn vote(who: &str, event: &str, at: u64, stance: Vote) -> Receipt {
    let mut r = derived(row(7), event, 0, at, at);
    r.event.actor = id(who);
    if let Action::Respond { vote, .. } = &mut r.event.action {
        *vote = stance;
    }
    r
}

fn decision(j: &Journal, terms: u64, name: &str) -> Receipt {
    let mut r = derived(
        row(6),
        name,
        j.head() + 1,
        2000 + (j.head() + 1) * 10,
        2000 + (j.head() + 1) * 10,
    );
    if let Action::Decide {
        read_revision,
        terms_revision,
        ..
    } = &mut r.event.action
    {
        *read_revision = j.head();
        *terms_revision = terms;
    }
    r
}

#[test]
fn votes_are_evaluated_at_first_unanimity_and_reads_keep_their_original_terms() {
    for (stance, expected) in [
        (Vote::Defer, ProposalStatus::Awaiting),
        (Vote::Decline, ProposalStatus::Declined),
    ] {
        for when in [800, 850, 851] {
            for flip in [false, true] {
                let mut j = prefix(6);
                let neg = vote("pat", "negative", when, stance);
                let mut pair = [neg, row(7)];
                if flip {
                    pair.reverse();
                }
                supply(&mut j, pair[0].clone());
                let early = state(&j);
                let old_read = early.current_terms_revision.unwrap();
                let d = decision(&j, old_read, "before.correction");
                supply(&mut j, d);
                supply(&mut j, pair[1].clone());
                let v = state(&j);
                let restored = Journal::restore(&j.save().unwrap()).unwrap();
                assert_eq!(restored.at_revision(7).unwrap(), early);
                assert_eq!(v.state.decisions.last().unwrap().terms_revision, old_read);
                let current = if when <= 850 { 1 } else { 2 };
                assert_eq!(v.current_terms_revision, Some(current));
                assert_eq!(
                    v.state.proposals[&id("ask")].status,
                    if when <= 850 {
                        expected
                    } else {
                        ProposalStatus::Agreed
                    }
                );
                if when <= 850 && flip {
                    let stale = decision(&j, 2, "stale");
                    check_reject(&mut j, stale);
                }
                let fresh = decision(&j, current, "current");
                supply(&mut j, fresh);
                if when <= 850 {
                    supply(&mut j, vote("pat", "reassent", 1000, Vote::Assent));
                    let v = state(&j);
                    if stance == Vote::Defer {
                        assert_eq!(v.current_terms_revision, Some(2));
                        assert_eq!(
                            v.state.current_version().unwrap().effective_at,
                            Some(clock(1000))
                        );
                    } else {
                        assert_eq!(v.current_terms_revision, Some(1));
                    }
                }
            }
        }
    }
}

#[test]
fn original_offers_observe_the_same_occurrence_rules_and_preclude_the_whole_chain() {
    for (when, stance, expected) in [
        (119, Vote::Decline, None),
        (120, Vote::Decline, None),
        (120, Vote::Defer, None),
        (119, Vote::Defer, Some(1)),
        (121, Vote::Decline, Some(1)),
    ] {
        for reverse in [true, false] {
            let mut j = prefix(1);
            let mut neg = derived(row(2), "initial.negative", 0, when, when);
            if let Action::RespondToOffer { vote, .. } = &mut neg.event.action {
                *vote = stance;
            }
            let mut pair = [neg, row(2)];
            if reverse {
                pair.reverse();
            }
            for r in pair {
                supply(&mut j, r);
            }
            assert_eq!(state(&j).current_terms_revision, expected);
        }
    }
    let mut j = Journal::restore(FILE).unwrap();
    let old = state(&j);
    let mut refusal = derived(row(2), "original.refusal", 0, 110, 110);
    if let Action::RespondToOffer { vote, .. } = &mut refusal.event.action {
        *vote = Vote::Decline;
    }
    supply(&mut j, refusal);
    let v = state(&j);
    assert_eq!(v.current_terms_revision, None);
    assert!(
        v.state
            .versions
            .iter()
            .all(|v| !v.supported_lineage && v.findings.is_empty())
    );
    assert_eq!(
        v.state.versions[1].unbound_findings[0].2,
        UnboundReason::UnsupportedAgreement
    );
    assert_eq!(
        v.state.proposals[&id("ask")].status,
        ProposalStatus::Superseded
    );
    assert_eq!(j.at_revision(8).unwrap(), old);
    let bad = decision(&j, 1, "void.original");
    check_reject(&mut j, bad);
}

fn competing(j: &mut Journal, name: &str, base: u64, opened: u64, effective: Clock, due: u64) {
    let mut propose = derived(row(3), name, 0, opened, opened);
    let Action::Propose {
        base_revision,
        change,
        ..
    } = &mut propose.event.action
    else {
        unreachable!()
    };
    *base_revision = base;
    let Change::Replace { terms } = change else {
        unreachable!()
    };
    terms.deadline.due_ms = due;
    let change = change.clone();
    supply(j, propose);
    for (i, actor) in ["agent", "pat", "lee"].into_iter().enumerate() {
        let mut r = vote(
            actor,
            &format!("{name}.{actor}"),
            opened + i as u64 + 1,
            Vote::Assent,
        );
        if i == 2 {
            r.event.occurred = effective;
        }
        if let Action::Respond {
            proposal_event,
            base_revision,
            change: target,
            ..
        } = &mut r.event.action
        {
            *proposal_event = id(name);
            *base_revision = base;
            *target = change.clone();
        }
        supply(j, r);
    }
}

#[test]
fn competing_and_dependent_agreements_are_not_resolved_by_arrival_order() {
    for (boundary, expected) in [
        (clock(845), Some(4)),
        (clock(855), Some(3)),
        (clock(850), None),
        (
            Clock {
                world_ms: 849,
                ai_ms: 426,
            },
            None,
        ),
    ] {
        let mut j = prefix(7);
        competing(&mut j, "child", 2, 1070, clock(1100), 1700);
        assert_eq!(state(&j).current_terms_revision, Some(3));
        let historical = state(&j);
        competing(&mut j, "alternate", 1, 700, boundary, 1500);
        let v = state(&j);
        assert_eq!(v.current_terms_revision, expected);
        assert_eq!(j.at_revision(historical.read_revision).unwrap(), historical);
        if expected.is_none() {
            assert_eq!(v.current_status, Some(Status::Contested));
            assert_eq!(v.state.conflicting_proposals.len(), 2);
            for terms in [1, 2, 3, 4] {
                let blocked = decision(&j, terms, "ambiguous");
                check_reject(&mut j, blocked);
            }
        }
        supply(
            &mut j,
            vote("pat", "refused.original.amendment", 800, Vote::Decline),
        );
        let v = state(&j);
        assert_eq!(v.current_terms_revision, Some(4));
        assert_eq!(
            v.state.current_version().unwrap().terms.deadline.due_ms,
            1500
        );
        assert_eq!(
            v.state.proposals[&id("child")].status,
            ProposalStatus::Superseded
        );
        assert_eq!(
            v.state.proposals[&id("ask")].status,
            ProposalStatus::Declined
        );
        let d = decision(&j, 4, "resolved");
        supply(&mut j, d);
        assert_eq!(
            state(&Journal::restore(&j.save().unwrap()).unwrap()),
            state(&j)
        );
    }
}

#[test]
fn unsupported_interval_withholds_previously_observed_outcomes_until_it_can_be_bound() {
    let mut j = prefix(7);
    supply(&mut j, derived(row(8), "old.v2.finding", 0, 880, 880));
    assert_eq!(state(&j).current_status, Some(Status::Fulfilled));
    supply(&mut j, vote("pat", "hold", 800, Vote::Defer));
    assert_eq!(
        state(&j).state.versions[1].unbound_findings[0].2,
        UnboundReason::UnsupportedAgreement
    );
    supply(&mut j, vote("pat", "agree.again", 920, Vote::Assent));
    assert_eq!(
        state(&j).state.versions[1].unbound_findings[0].2,
        UnboundReason::BeforeEffectiveTerms
    );
    assert!(state(&j).state.versions[1].findings.is_empty());
    let d = decision(&j, 2, "newly.formed");
    supply(&mut j, d);
}

#[test]
fn crossed_formation_evidence_does_not_keep_an_actionable_assumption() {
    let mut j = prefix(7);
    let mut negative = vote("pat", "crossed", 849, Vote::Defer);
    negative.event.occurred.ai_ms = 426;
    supply(&mut j, negative);
    assert_eq!(state(&j).current_terms_revision, None);
    assert_eq!(state(&j).current_status, Some(Status::Contested));
    let d = decision(&j, 2, "no.order");
    check_reject(&mut j, d);
}

fn named_parties(counterparties: &[Id], required: &[Id]) -> Receipt {
    let mut offer = row(1);
    let Action::Offer { offer: contents } = &mut offer.event.action else {
        unreachable!()
    };
    contents.counterparties = counterparties.to_vec();
    contents.required_authorizers = required.to_vec();
    offer
}

fn with_roster(counterparties: &[Id], required: &[Id]) -> Journal {
    let mut j = prefix(0);
    j.append(named_parties(counterparties, required)).unwrap();
    j.append(row(2)).unwrap();
    let mut proposal = row(3);
    let Action::Propose {
        required_authorizers,
        ..
    } = &mut proposal.event.action
    else {
        unreachable!()
    };
    *required_authorizers = required.to_vec();
    j.append(proposal).unwrap();
    j
}

#[test]
fn direct_counterparty_authority_is_required_even_for_cancellation() {
    let mut j = prefix(0);
    let people = [id("pat"), id("lee")];
    for roster in [
        vec![],
        vec![id("agent")],
        vec![id("pat"), id("pat")],
        vec![id("proxy")],
    ] {
        check_reject(&mut j, named_parties(&people, &roster));
    }
    let mut j = with_roster(&people, &[id("pat")]);
    let silent = state(&j);
    let p = &silent.state.proposals[&id("ask")];
    assert_eq!(p.send_read_revision, Some(2));
    assert!(p.positions[&id("pat")].alternatives.is_empty());
    check_reject(&mut j, row(4));
    check_reject(&mut j, row(7));
    let mut proxy = row(5);
    proxy.event.origin = Origin::OwnSendReceipt;
    check_reject(&mut j, proxy);
    let mut substitute = row(5);
    let Action::Respond { change, .. } = &mut substitute.event.action else {
        unreachable!()
    };
    *change = Change::Cancel {};
    check_reject(&mut j, substitute);
    let mut wrong_roster = derived(row(3), "cancel", 4, 710, 720);
    let Action::Propose {
        required_authorizers,
        change,
        ..
    } = &mut wrong_roster.event.action
    else {
        unreachable!()
    };
    *required_authorizers = vec![id("agent")];
    *change = Change::Cancel {};
    check_reject(&mut j, wrong_roster);
    assert_eq!(silent, state(&j));

    supply(&mut j, vote("pat", "hold", 720, Vote::Defer));
    let held = state(&j);
    let p = &held.state.proposals[&id("ask")];
    assert_eq!(p.positions[&id("pat")].vote, Some(Vote::Defer));
    assert_eq!(p.status, ProposalStatus::Awaiting);
    supply(&mut j, row(5));
    let v = state(&j);
    assert_eq!(v.current_terms_revision, Some(2));
    assert_eq!(
        v.state.versions[1].agreement_event_ids,
        [id("ask"), id("pat.assent")]
    );

    // Only Pat has amendment authority. The actor's request is still insufficient.
    let mut cancel = derived(row(3), "cancel", 0, 2100, 2100);
    let Action::Propose {
        base_revision,
        required_authorizers,
        change,
    } = &mut cancel.event.action
    else {
        unreachable!()
    };
    *base_revision = 2;
    *change = Change::Cancel {};
    *required_authorizers = vec![id("pat")];
    cancel.revision = j.head() + 1;
    j.append(cancel).unwrap();
    assert_eq!(state(&j).current_terms_revision, Some(2));
    let mut response = vote("pat", "pat.cancel", 2110, Vote::Assent);
    response.revision = j.head() + 1;
    response.event.action = Action::Respond {
        proposal_event: id("cancel"),
        base_revision: 2,
        change: Change::Cancel {},
        vote: Vote::Assent,
    };
    j.append(response).unwrap();
    let cancelled = state(&j);
    assert_eq!(cancelled.current_status, Some(Status::CancelledByAgreement));
    assert_eq!(cancelled.state.versions[2].parent_event, Some(id("ask")));
    for n in [2, 3] {
        let mut again = derived(row(3), "again", j.head() + 1, 2150, 2150);
        let Action::Propose {
            base_revision,
            required_authorizers,
            ..
        } = &mut again.event.action
        else {
            unreachable!()
        };
        *base_revision = n;
        *required_authorizers = vec![id("pat")];
        check_reject(&mut j, again);
    }
}

#[test]
fn forecast_source_and_miss_support_do_not_alias_observation_evidence() {
    let mut j = prefix(6);
    for key in ["e.self.assent", "f.deliver", "measured.ref", "feasible"] {
        let mut miss = evidence("miss", clock(1050));
        let Action::ConfirmMiss {
            nonfulfilment_ref, ..
        } = &mut miss.event.action
        else {
            unreachable!()
        };
        *nonfulfilment_ref = id(key);
        check_reject(&mut j, miss);
    }
    let mut altered = decision(&j, 1, "switch");
    let Action::Decide { candidates, .. } = &mut altered.event.action else {
        unreachable!()
    };
    candidates[0].predicted_completion_ms = Some(800);
    check_reject(&mut j, altered);
    supply(&mut j, evidence("miss", clock(1050)));
    let mut borrowed = decision(&j, 1, "borrowed");
    borrowed.event.evidence_ref = id("absent");
    check_reject(&mut j, borrowed);
    assert_eq!(state(&j).current_status, Some(Status::MissedConfirmed));
}

#[test]
fn own_actions_use_only_their_actual_prefix_and_keep_the_decision_evidence() {
    let mut j = prefix(7);
    let before = state(&j);
    let d = &before.state.decisions[0];
    assert_eq!(d.terms_event, id("offer"));
    assert_eq!(
        d.read_event_ids,
        [
            id("offer"),
            id("accept"),
            id("ask"),
            id("self.assent"),
            id("pat.assent")
        ]
    );
    for origin in [Origin::AgentObservation, Origin::OwnSendReceipt] {
        let mut stale = derived(row(3), "stale.ask", 8, 1100, 1300);
        stale.event.origin = origin;
        check_reject(&mut j, stale);
    }
    let mut omitted = derived(row(6), "omitted", 8, 1051, 1300);
    omitted.event.occurred.ai_ms = 525;
    check_reject(&mut j, omitted);
    assert_eq!(state(&j), before);
    // Although known only now, this request was actually sent before Lee's response arrived.
    let earlier = derived(row(3), "earlier", 8, 980, 1300);
    j.append(earlier).unwrap();
    assert_eq!(
        state(&j).state.proposals[&id("earlier")].send_read_revision,
        Some(6)
    );
    assert_eq!(j.at_revision(7).unwrap(), before);
}

#[test]
fn crossed_original_votes_leave_only_real_witnesses_and_no_unconditional_authority() {
    let mut j = prefix(2);
    let mut veto = derived(row(2), "veto", 3, 119, 130);
    veto.event.occurred.ai_ms = 61;
    let Action::RespondToOffer { vote, .. } = &mut veto.event.action else {
        unreachable!()
    };
    *vote = Vote::Decline;
    j.append(veto).unwrap();
    let v = state(&j);
    assert_eq!(v.current_status, Some(Status::Contested));
    assert_eq!(v.current_terms_revision, None);
    assert_eq!(v.state.versions[0].effective_at, None);
    let mut outcomes: Vec<_> = v
        .state
        .alternatives
        .iter()
        .map(|a| {
            let c = &a.consents[&id("offer")];
            (
                c.status,
                c.witnesses.clone(),
                c.latest[&id("agent")].vote,
                a.current.clone(),
            )
        })
        .collect();
    outcomes.sort();
    assert_eq!(
        outcomes,
        [
            (
                ProposalStatus::Declined,
                vec![id("veto")],
                Vote::Assent,
                None
            ),
            (
                ProposalStatus::Agreed,
                vec![id("accept")],
                Vote::Decline,
                Some(id("offer"))
            ),
        ]
    );
    let bad = decision(&j, 1, "joint");
    check_reject(&mut j, bad);
    check_reject(&mut j, derived(row(3), "new.ask", 4, 700, 700));
    assert_eq!(j.at_revision(2).unwrap(), state(&prefix(2)));
}

#[test]
fn competing_identical_terms_keep_distinct_ids_and_children_follow_only_their_parent() {
    for alternate_first in [false, true] {
        let mut j = prefix(if alternate_first { 3 } else { 7 });
        competing(&mut j, "alternate", 1, 700, clock(850), 1400);
        if alternate_first {
            for r in [row(4), row(5), row(7)] {
                supply(&mut j, r);
            }
        }
        let tied = state(&j);
        let v = &tied.state.versions;
        assert_eq!(tied.current_terms_revision, None);
        assert_eq!(tied.current_status, Some(Status::Contested));
        assert_eq!(
            tied.state.conflicting_proposals,
            [id("alternate"), id("ask")]
        );
        assert_eq!(v[1].terms, v[2].terms);
        assert_ne!(v[1].proposal_event, v[2].proposal_event);
        assert_eq!(
            v[1].proposal_event,
            id(if alternate_first { "alternate" } else { "ask" })
        );
        assert!(
            tied.state
                .alternatives
                .iter()
                .all(|a| a.ties == [id("alternate"), id("ask")])
        );
        let mut unknown = derived(row(3), "unknown", j.head() + 1, 2130, 2200);
        unknown.event.actor = id("pat");
        unknown.event.origin = Origin::AgentObservation;
        let Action::Propose { base_revision, .. } = &mut unknown.event.action else {
            unreachable!()
        };
        *base_revision = 4;
        check_reject(&mut j, unknown);
        let mut blocked = derived(row(3), "child", j.head() + 1, 2140, 2200);
        let Action::Propose {
            base_revision,
            change,
            ..
        } = &mut blocked.event.action
        else {
            unreachable!()
        };
        *base_revision = 2;
        *change = Change::Cancel {};
        check_reject(&mut j, blocked.clone());

        // A directly observed third-party proposal can be recorded as evidence.
        // It cannot settle the tie or obtain power via the other parent's number.
        blocked.event.actor = id("pat");
        blocked.event.origin = Origin::AgentObservation;
        j.append(blocked).unwrap();
        for (i, name) in ["agent", "lee", "pat"].into_iter().enumerate() {
            let mut r = vote(
                name,
                &format!("child.{name}"),
                2150 + i as u64,
                Vote::Assent,
            );
            r.event.action = Action::Respond {
                proposal_event: id("child"),
                base_revision: 2,
                change: Change::Cancel {},
                vote: Vote::Assent,
            };
            r.revision = j.head() + 1;
            r.received = clock(2200);
            j.append(r).unwrap();
        }
        let child = state(&j);
        assert_eq!(child.current_terms_revision, None);
        assert_eq!(
            child.state.proposals[&id("child")].consent,
            ProposalStatus::Agreed
        );
        assert_eq!(
            child.state.versions[3].parent_event,
            Some(v[1].proposal_event.clone())
        );
        assert!(!child.state.versions[3].supported_lineage);
        j.append(derived(
            vote("pat", "prior.veto", 800, Vote::Decline),
            "prior.veto",
            j.head() + 1,
            800,
            2300,
        ))
        .unwrap();
        let resolved = state(&j);
        assert_eq!(
            resolved.current_terms_revision,
            Some(if alternate_first { 4 } else { 3 })
        );
        assert_eq!(
            resolved.state.versions[3].supported_lineage,
            alternate_first
        );
        assert_eq!(j.at_revision(tied.read_revision).unwrap(), tied);
        assert_eq!(
            state(&Journal::restore(&j.save().unwrap()).unwrap()),
            resolved
        );
    }
}

#[test]
fn every_boundary_is_used_for_outcomes_and_late_corrections() {
    let mut j = prefix(5);
    let mut other = row(7);
    other.event.occurred = Clock {
        world_ms: 740,
        ai_ms: 380,
    };
    supply(&mut j, other);
    let v = state(&j);
    assert_eq!(v.current_terms_revision, Some(2));
    let amended = &v.state.versions[1];
    assert_eq!(amended.effective_at, None);
    assert_eq!(
        amended.possible_starts.iter().copied().collect::<Vec<_>>(),
        [
            Clock {
                world_ms: 740,
                ai_ms: 380
            },
            clock(750)
        ]
    );
    let chooser = decision(&j, 2, "using.either");
    supply(&mut j, chooser);
    let before = state(&j);
    let mut finding = derived(row(8), "early.v2", 0, 755, 755);
    finding.event.occurred.ai_ms = 377;
    supply(&mut j, finding);
    let view = state(&j);
    assert_eq!(view.current_status, Some(Status::Contested));
    assert_eq!(view.current_terms_revision, Some(2));
    let mut pairs: Vec<_> = view
        .state
        .alternatives
        .iter()
        .map(|a| {
            (
                a.consents[&id("ask")].agreed_at.unwrap(),
                a.findings[&id("early.v2")],
                a.current_status,
            )
        })
        .collect();
    pairs.sort();
    assert_eq!(
        pairs,
        [
            (
                Clock {
                    world_ms: 740,
                    ai_ms: 380
                },
                None,
                Some(Status::Fulfilled)
            ),
            (
                Clock {
                    world_ms: 740,
                    ai_ms: 380
                },
                Some(UnboundReason::BeforeEffectiveTerms),
                Some(Status::Unknown)
            ),
            (clock(750), None, Some(Status::Fulfilled)),
        ]
    );
    let unsound = decision(&j, 2, "not.always");
    check_reject(&mut j, unsound);
    assert_eq!(j.at_revision(before.read_revision).unwrap(), before);
}

#[test]
fn correction_can_reveal_a_conflict_but_cannot_discard_either_original() {
    let mut j = prefix(7);
    supply(
        &mut j,
        derived(
            evidence("delivery", clock(905)),
            "old.delivery",
            0,
            905,
            905,
        ),
    );
    supply(&mut j, evidence("miss", clock(1005)));
    let prior = state(&j);
    assert_eq!(prior.current_terms_revision, Some(2));
    assert_eq!(prior.state.versions[0].unbound_findings.len(), 2);
    supply(&mut j, vote("pat", "veto", 800, Vote::Decline));
    let conflict = state(&j);
    assert_eq!(conflict.current_terms_revision, None);
    assert_eq!(conflict.current_status, Some(Status::Contested));
    assert_eq!(conflict.state.contested_revision, Some(1));
    let v = &conflict.state.versions[0];
    assert!(v.contested_outcomes);
    assert!(v.findings.is_empty());
    assert_eq!(v.unbound_findings.len(), 2);
    assert!(
        v.unbound_findings
            .iter()
            .all(|(_, _, why)| *why == UnboundReason::ContradictoryEvidence)
    );
    assert_eq!(conflict.state.versions[1].contested_base, Some(1));
    let stale = decision(&j, 1, "conflict");
    check_reject(&mut j, stale);
    let restored = Journal::restore(&j.save().unwrap()).unwrap();
    assert_eq!(restored.at_revision(prior.read_revision).unwrap(), prior);
    assert_eq!(state(&restored), conflict);
}

#[test]
fn deadline_clock_selects_both_timeliness_and_whether_old_miss_is_supported() {
    for basis in ["world_sim", "ai_logical"] {
        let at = |time| {
            if basis == "world_sim" {
                Clock {
                    world_ms: time,
                    ai_ms: time + 600,
                }
            } else {
                Clock {
                    world_ms: time + 600,
                    ai_ms: time,
                }
            }
        };
        let journal = || {
            let mut raw = archive();
            raw["receipts"].as_array_mut().unwrap().truncate(5);
            raw["receipts"][0]["event"]["action"]["offer"]["terms"]["deadline"]["time_basis"] =
                basis.into();
            raw["receipts"][1]["event"]["action"]["terms"]["deadline"]["time_basis"] = basis.into();
            Journal::restore(&serde_json::to_vec(&raw).unwrap()).unwrap()
        };
        let record = |j: &mut Journal, mut r: Receipt, time| {
            r.revision = j.head() + 1;
            r.event.occurred = at(time);
            r.received = clock(4500 + r.revision);
            j.append(r).unwrap();
        };
        for t in [999, 1000, 1001] {
            let mut j = journal();
            assert_eq!(
                j.view(5, at(t)).unwrap().current_status,
                Some(if t <= 1000 {
                    Status::Active
                } else {
                    Status::Unknown
                })
            );
            record(&mut j, evidence("delivery", at(t)), t);
            assert_eq!(
                state(&j).current_status,
                Some(if t <= 1000 {
                    Status::Fulfilled
                } else {
                    Status::Unknown
                })
            );
            record(&mut j, row(7), 1100);
            assert_eq!(
                state(&j).current_terms_revision,
                Some(if t <= 1000 { 1 } else { 2 })
            );

            let mut j = journal();
            record(&mut j, row(7), t);
            let mut early = evidence("miss", at(1000));
            early.received = clock(4700);
            check_reject(&mut j, early);
            record(&mut j, evidence("miss", at(1200)), 1200);
            let v = state(&j);
            assert_eq!(v.current_terms_revision, Some(2));
            let original = &v.state.versions[0];
            if t <= 1000 {
                assert_eq!(
                    original.unbound_findings[0].2,
                    UnboundReason::DeadlineSuperseded
                );
            } else {
                assert_eq!(original.status_at(clock(4600)), Status::MissedConfirmed);
                assert!(matches!(original.findings[0].1, Finding::Missed { .. }));
            }
        }
    }
}

#[test]
fn full_roster_including_sixty_fifth_signer_is_not_truncated() {
    let mut people = vec![id("pat")];
    for i in 1..64 {
        people.push(id(&format!("member.{i}")));
    }
    let mut required = people.clone();
    required.push(id("agent"));
    let mut j = with_roster(&people, &required);
    people.push(id("extra"));
    check_reject(&mut prefix(0), named_parties(&people, &required));
    for (i, party) in required.iter().enumerate() {
        let r = vote(&party.to_string(), &format!("aye.{i}"), 750, Vote::Assent);
        if i == 64 {
            let v = state(&j);
            assert_eq!(v.current_terms_revision, Some(1));
            assert!(
                v.state.proposals[&id("ask")].positions[party]
                    .alternatives
                    .is_empty()
            );
        }
        supply(&mut j, r);
    }
    let v = state(&j);
    assert_eq!(v.current_terms_revision, Some(2));
    assert_eq!(v.state.order_count, 1);
    assert_eq!(
        v.state.alternatives[0].consents[&id("ask")].witnesses.len(),
        65
    );
    assert_eq!(state(&Journal::restore(&j.save().unwrap()).unwrap()), v);
    println!("65 simultaneous direct assent witnesses required including last signer");
}

fn rejected_limit(j: &mut Journal, r: Receipt, expected: &str) {
    let bytes = j.save().unwrap();
    let prior = state(j);
    let err = j.append(r).unwrap_err();
    assert!(
        matches!(err,Error::Limit(reason) if reason==expected),
        "{err}"
    );
    assert_eq!(j.save().unwrap(), bytes);
    assert_eq!(state(j), prior);
    assert_eq!(state(&Journal::restore(&bytes).unwrap()), prior);
}

#[test]
fn bounded_snapshot_receipts_linear_history_and_decision_size() {
    let mut bytes = FILE.to_vec();
    bytes.resize(MAX_INPUT_BYTES, b' ');
    assert_eq!(Journal::restore(&bytes).unwrap().head(), 8);
    bytes.push(b' ');
    assert!(matches!(
        Journal::restore(&bytes),
        Err(Error::Limit("input bytes"))
    ));
    let mut j = prefix(2);
    for i in 3..=MAX_RECEIPTS + 1 {
        let n = i as u64;
        let r = derived(row(2), &format!("repeated.{i}"), n, 200 + n, 200 + n);
        if i > MAX_RECEIPTS {
            rejected_limit(&mut j, r, "receipts");
        } else {
            j.append(r).unwrap();
        }
    }
    let v = state(&j);
    assert_eq!(v.current_terms_revision, Some(1));
    assert_eq!(v.state.order_count, 1);
    assert_eq!(v.state.versions[0].effective_at, Some(clock(120)));
    assert_eq!(v.state.request.unwrap().replies.len(), MAX_RECEIPTS - 1);

    let mut j = prefix(5);
    let mut large = row(6);
    let Action::Decide { candidates, .. } = &mut large.event.action else {
        unreachable!()
    };
    for i in candidates.len()..=MAX_CANDIDATES {
        candidates.push(Candidate {
            action_id: id(&format!("action.{i}")),
            forecast_ref: id(&format!("estimate.{i}")),
            feasible: true,
            predicted_completion_ms: None,
        });
    }
    rejected_limit(&mut j, large.clone(), "candidates");
    let Action::Decide { candidates, .. } = &mut large.event.action else {
        unreachable!()
    };
    candidates.pop();
    j.append(large).unwrap();
    assert_eq!(
        state(&j).state.decisions[0].candidates.len(),
        MAX_CANDIDATES
    );
    println!(
        "Input bytes {MAX_INPUT_BYTES}, ordered receipts {MAX_RECEIPTS}, candidates {MAX_CANDIDATES}, checked at limit and one over"
    );
}

fn wide_ballot(index: u64) -> Receipt {
    let mut r = vote("agent", &format!("wide.{index}"), 800 + index, Vote::Assent);
    r.revision = 4 + index;
    r.received = clock(1200 + index);
    r.event.occurred.ai_ms = 420 - index;
    r
}

#[test]
fn eight_crossed_ticks_complete_but_the_ninth_cannot_publish_a_partial_projection() {
    let mut j = prefix(3);
    for i in 0..8 {
        j.append(wide_ballot(i)).unwrap();
    }
    let prior = state(&j);
    assert_eq!(prior.state.order_count, 40320);
    assert_eq!(prior.state.alternatives.len(), 8);
    assert_eq!(prior.current_terms_revision, Some(1));
    let agent = &prior.state.proposals[&id("ask")].positions[&id("agent")];
    assert_eq!(agent.vote, Some(Vote::Assent));
    assert_eq!(agent.alternatives.len(), 8);
    rejected_limit(&mut j, wide_ballot(8), "order search nodes");
    println!(
        "8 crossed ticks, 40320 orders, 8 real latest witnesses. 9th exceeds {MAX_SEARCH_NODES} nodes"
    );
}

// One pair per independent speaker gives exactly two possible latest stances.
// Pat remains silent, so all combinations still leave the original actionable.
fn independent_pairs(extra_proposals: usize) -> Journal {
    let mut people = vec![id("pat")];
    for i in 0..9 {
        people.push(id(&format!("member.{i}")));
    }
    let mut j = with_roster(&people, &people);
    for i in 0..extra_proposals {
        let mut r = derived(
            row(3),
            &format!("sibling.{i}.{}", "x".repeat(110)),
            0,
            700,
            700,
        );
        r.event.origin = Origin::AgentObservation;
        r.event.actor = id("pat");
        let Action::Propose {
            required_authorizers,
            ..
        } = &mut r.event.action
        else {
            unreachable!()
        };
        required_authorizers.clone_from(&people);
        supply(&mut j, r);
    }
    j
}

fn paired_vote(j: &Journal, i: u64) -> Receipt {
    let n = i / 2;
    let mut r = vote(
        &format!("member.{n}"),
        &format!("vote.{i}"),
        800 + 4 * n + i % 2,
        if i.is_multiple_of(2) {
            Vote::Assent
        } else {
            Vote::Defer
        },
    );
    r.event.occurred.ai_ms = 401 + 2 * n - i % 2;
    r.revision = j.head() + 1;
    r.received = clock(3000 + i);
    r
}

#[test]
fn bounds_distinguish_too_many_combinations_from_too_many_output_bytes() {
    let mut j = independent_pairs(0);
    for i in 0..17 {
        j.append(paired_vote(&j, i)).unwrap();
    }
    let v = state(&j);
    assert_eq!(v.state.alternatives.len(), MAX_ALTERNATIVES);
    assert_eq!(v.current_terms_revision, Some(1));
    let extra = paired_vote(&j, 17);
    rejected_limit(&mut j, extra, "joint alternatives");

    let mut large = independent_pairs(60);
    for i in 0..15 {
        large.append(paired_vote(&large, i)).unwrap();
    }
    let prior = state(&large);
    let size = serde_json::to_vec(&prior).unwrap().len();
    assert_eq!(prior.state.alternatives.len(), 128);
    assert!(size < MAX_OUTPUT_BYTES);
    let extra = paired_vote(&large, 15);
    rejected_limit(&mut large, extra, "joint alternative bytes");
    println!(
        "256 alternative cap and {MAX_OUTPUT_BYTES} byte cap. Prior 128 alternatives occupy {size} bytes"
    );
}

#[test]
fn repeated_prefix_reconstruction_obeys_the_same_cumulative_bound_on_restore() {
    let mut j = prefix(3);
    for i in 0..6 {
        j.append(wide_ballot(i)).unwrap();
    }
    for n in 10..=MAX_RECEIPTS as u64 {
        let r = derived(row(4), &format!("tail.{n}"), n, 1400 + n, 1400 + n);
        match j.append(r.clone()) {
            Ok(Append::Recorded) => continue,
            Err(Error::Limit("cumulative replay work")) => {
                let prior = state(&j);
                assert_eq!(prior.state.order_count, 720);
                let bytes = j.save().unwrap();
                let mut source: Value = serde_json::from_slice(&bytes).unwrap();
                source["receipts"]
                    .as_array_mut()
                    .unwrap()
                    .push(serde_json::to_value(r).unwrap());
                assert!(matches!(
                    Journal::restore(&serde_json::to_vec(&source).unwrap()),
                    Err(Error::Limit("cumulative replay work"))
                ));
                assert_eq!(state(&Journal::restore(&bytes).unwrap()), prior);
                println!(
                    "720 extensions, cumulative work exceeds {MAX_REPLAY_WORK} at receipt {n}, prior view intact"
                );
                return;
            }
            other => panic!("unexpected append {other:?}"),
        }
    }
    panic!("cumulative limit was not enforced");
}

#[test]
fn observations_arriving_on_either_side_of_a_correction_use_the_same_new_interval() {
    for outcome_first in [false, true] {
        let mut j = prefix(7);
        let observed = derived(row(8), "formerly.timely", 0, 880, 880);
        if outcome_first {
            supply(&mut j, observed.clone());
            assert_eq!(state(&j).current_status, Some(Status::Fulfilled));
        }
        let before = state(&j);
        supply(&mut j, vote("pat", "hold", 800, Vote::Defer));
        let unsupported = state(&j);
        assert_eq!(unsupported.current_terms_revision, Some(1));
        assert!(unsupported.state.versions[1].findings.is_empty());
        check_reject(
            &mut j,
            derived(
                row(8),
                "never.possible",
                unsupported.read_revision + 1,
                790,
                2300,
            ),
        );
        supply(&mut j, vote("pat", "renew", 920, Vote::Assent));
        if !outcome_first {
            supply(&mut j, observed);
        }
        let corrected = state(&j);
        assert_eq!(corrected.current_terms_revision, Some(2));
        assert_eq!(corrected.current_status, Some(Status::Unknown));
        let v = &corrected.state.versions[1];
        assert_eq!(v.effective_at, Some(clock(920)));
        assert!(v.findings.is_empty());
        assert_eq!(v.unbound_findings[0].2, UnboundReason::BeforeEffectiveTerms);
        assert_eq!(j.at_revision(before.read_revision).unwrap(), before);
        // Another late assent predating the hold cannot revive the earlier interval.
        supply(&mut j, vote("pat", "still.earlier", 795, Vote::Assent));
        assert!(state(&j).state.versions[1].findings.is_empty());
        // A newly reported post-hold assent changes the start to 860. Only now
        // does the observation at 880 bind to the originally named version.
        supply(&mut j, vote("pat", "now.eligible", 860, Vote::Assent));
        let eligible = state(&j);
        assert_eq!(eligible.current_status, Some(Status::Fulfilled));
        assert_eq!(eligible.state.versions[1].effective_at, Some(clock(860)));
        assert_eq!(
            eligible.state.versions[1].findings[0].0.event_id,
            id("formerly.timely")
        );
        assert!(eligible.state.versions[0].findings.is_empty());
        let restored = Journal::restore(&j.save().unwrap()).unwrap();
        assert_eq!(
            restored.at_revision(corrected.read_revision).unwrap(),
            corrected
        );
        assert_eq!(state(&restored), eligible);
    }
}

#[test]
fn earlier_original_fulfilment_precludes_signed_descendants_and_their_deliveries() {
    let mut j = prefix(7);
    competing(&mut j, "child", 2, 1070, clock(1100), 1700);
    let mut child_delivery = derived(row(8), "child.delivery", 0, 1200, 1200);
    let Action::ObserveMilestone { terms_revision, .. } = &mut child_delivery.event.action else {
        unreachable!()
    };
    *terms_revision = 3;
    supply(&mut j, child_delivery);
    let before = state(&j);
    assert_eq!(before.current_terms_revision, Some(3));
    assert_eq!(before.current_status, Some(Status::Fulfilled));
    supply(&mut j, evidence("delivery", clock(800)));
    let v = state(&j);
    assert_eq!(v.current_terms_revision, Some(1));
    assert_eq!(v.current_status, Some(Status::Fulfilled));
    for descendant in &v.state.versions[1..] {
        assert_eq!(
            descendant.precluded_by.as_ref().unwrap().event_id,
            id("measured")
        );
        assert!(!descendant.supported_lineage);
        assert!(descendant.findings.is_empty());
    }
    assert_eq!(
        v.state.versions[2].unbound_findings[0].2,
        UnboundReason::BaseAlreadyFulfilled
    );
    assert_eq!(j.at_revision(before.read_revision).unwrap(), before);
}

#[test]
fn crossed_gaps_dispute_the_observation_but_leave_the_same_usable_terms() {
    let mut j = prefix(2);
    let gap = |name, reason, at| {
        let mut r = derived(row(8), name, 0, 900, 900);
        r.event.origin = Origin::ObservationGap;
        r.event.occurred = at;
        r.event.action = Action::Gap {
            terms_revision: 1,
            reason,
        };
        r
    };
    supply(&mut j, gap("hidden", Gap::Censored, clock(890)));
    supply(
        &mut j,
        gap(
            "uncertain",
            Gap::Unknown,
            Clock {
                world_ms: 880,
                ai_ms: 450,
            },
        ),
    );
    let prior = state(&j);
    assert_eq!(prior.current_terms_revision, Some(1));
    assert_eq!(prior.current_status, Some(Status::Contested));
    assert_eq!(
        prior.state.versions[0].possible_outcomes,
        std::collections::BTreeSet::from([Status::Censored, Status::Unknown])
    );
    assert_eq!(prior.state.versions[0].findings.len(), 2);
    let choice = decision(&j, 1, "same.terms");
    supply(&mut j, choice);
    assert_eq!(state(&j).state.decisions[0].terms_revision, 1);
    supply(&mut j, gap("later", Gap::Unknown, clock(950)));
    assert_eq!(state(&j).current_status, Some(Status::Unknown));
    supply(&mut j, gap("later.hidden", Gap::Censored, clock(950)));
    assert_eq!(state(&j).current_status, Some(Status::Censored));
    assert_eq!(j.at_revision(prior.read_revision).unwrap(), prior);
}

// The completion number is expressed on the deadline clock of the terms
// actually read. Keep that clock in the identity even across later amendments.
fn forecast_history(original: TimeBasis, amended: TimeBasis) -> Journal {
    let mut data = archive();
    let rows = data["receipts"].as_array_mut().unwrap();
    rows.truncate(7);
    rows[0]["event"]["action"]["offer"]["terms"]["deadline"]["time_basis"] = json!(original);
    rows[1]["event"]["action"]["terms"]["deadline"]["time_basis"] = json!(original);
    for i in [2, 3, 4, 6] {
        rows[i]["event"]["action"]["change"]["terms"]["deadline"]["time_basis"] = json!(amended);
    }
    // Match the R5 counterexample's single cited prediction.
    rows[5]["event"]["action"]["candidates"] = json!([rows[5]["event"]["action"]["candidates"][2]]);
    Journal::restore(&serde_json::to_vec(&data).unwrap()).unwrap()
}

fn forecast_retry(j: &Journal) -> Receipt {
    let mut r = derived(j.receipts()[5].clone(), "choice.second", 8, 1100, 1100);
    let Action::Decide {
        terms_revision,
        read_revision,
        ..
    } = &mut r.event.action
    else {
        unreachable!()
    };
    *terms_revision = 2;
    *read_revision = 7;
    r
}

fn reject_forecast(j: &mut Journal, r: Receipt) {
    let before = state(j);
    let bytes = j.save().unwrap();
    let mut raw: Value = serde_json::from_slice(&bytes).unwrap();
    raw["receipts"].as_array_mut().unwrap().push(json!(r));
    assert!(
        matches!(Journal::restore(&serde_json::to_vec(&raw).unwrap()),Err(Error::Invalid(message)) if message.contains("forecast"))
    );
    assert!(matches!(j.append(r),Err(Error::Invalid(message)) if message.contains("forecast")));
    assert_eq!(j.save().unwrap(), bytes);
    assert_eq!(state(j), before);
    assert_eq!(state(&Journal::restore(&bytes).unwrap()), before);
}

#[test]
fn forecast_evidence_binds_exact_candidate_and_read_clock_in_both_directions() {
    use TimeBasis::*;
    for original in [WorldSim, AiLogical] {
        for amended in [WorldSim, AiLogical] {
            let mut j = forecast_history(original, amended);
            let prior = state(&j);
            let mut retry = forecast_retry(&j);
            if original != amended {
                reject_forecast(&mut j, retry.clone());
                let Action::Decide { candidates, .. } = &mut retry.event.action else {
                    unreachable!()
                };
                candidates[0].forecast_ref = id("f.independent.detour");
            }
            for change in [Some(1199), None] {
                let mut changed = forecast_retry(&j);
                let Action::Decide { candidates, .. } = &mut changed.event.action else {
                    unreachable!()
                };
                candidates[0].predicted_completion_ms = change;
                reject_forecast(&mut j, changed);
            }
            assert_eq!(j.append(retry.clone()).unwrap(), Append::Recorded);
            assert_eq!(j.append(retry).unwrap(), Append::Duplicate);
            let after = state(&j);
            let decisions = &after.state.decisions;
            assert_eq!(decisions.len(), 2);
            assert_eq!(decisions[0].terms.deadline.time_basis, original);
            assert_eq!(decisions[1].terms.deadline.time_basis, amended);
            assert_eq!(decisions[0].terms.deadline.due_ms, 1000);
            assert_eq!(decisions[1].terms.deadline.due_ms, 1400);
            assert_eq!(
                decisions[0].candidates == decisions[1].candidates,
                original == amended
            );
            let restored = Journal::restore(&j.save().unwrap()).unwrap();
            assert_eq!(restored.at_revision(7).unwrap(), prior);
            assert_eq!(state(&restored), after);
        }
    }
}

#[test]
fn unselected_clock_conflict_rolls_back_all_references_and_late_reads_keep_their_basis() {
    let mut j = forecast_history(TimeBasis::WorldSim, TimeBasis::AiLogical);
    let mut r = forecast_retry(&j);
    let Action::Decide {
        candidates,
        selected_action,
        ..
    } = &mut r.event.action
    else {
        unreachable!()
    };
    *selected_action = id("consult");
    candidates.insert(
        0,
        Candidate {
            action_id: id("consult"),
            feasible: true,
            forecast_ref: id("f.new"),
            predicted_completion_ms: Some(610),
        },
    );
    reject_forecast(&mut j, r.clone());
    // The same first ref can now carry a corrected estimate, as its whole
    // previous receipt was rejected. The second uses a distinct AI source.
    let Action::Decide { candidates, .. } = &mut r.event.action else {
        unreachable!()
    };
    candidates[0].predicted_completion_ms = Some(611);
    candidates[1].forecast_ref = id("f.detour.ai");
    j.append(r).unwrap();
    let prior = state(&j);

    // Received after the AI revision, but read the original world deadline.
    let late = derived(j.receipts()[5].clone(), "old.choice", 9, 899, 1150);
    let mut conflict = late.clone();
    let Action::Decide { candidates, .. } = &mut conflict.event.action else {
        unreachable!()
    };
    candidates[0].forecast_ref = id("f.detour.ai");
    reject_forecast(&mut j, conflict);
    j.append(late).unwrap();
    let after = state(&j);
    assert_eq!(after.current_terms_revision, Some(2));
    assert_eq!(
        after.state.decisions[2].terms.deadline.time_basis,
        TimeBasis::WorldSim
    );
    let restored = Journal::restore(&j.save().unwrap()).unwrap();
    assert_eq!(restored.at_revision(8).unwrap(), prior);
    assert_eq!(state(&restored), after);
}

#[test]
fn unavailable_estimate_keeps_its_reference_clock_and_candidate_identity() {
    for amended in [TimeBasis::WorldSim, TimeBasis::AiLogical] {
        let seed = forecast_history(TimeBasis::WorldSim, amended);
        let mut data: Value = serde_json::from_slice(&seed.save().unwrap()).unwrap();
        data["receipts"][5]["event"]["action"]["candidates"][0]["predicted_completion_ms"] =
            Value::Null;
        let mut j = Journal::restore(&serde_json::to_vec(&data).unwrap()).unwrap();
        let retry = forecast_retry(&j);
        let mut changed = retry.clone();
        let Action::Decide {
            candidates,
            selected_action,
            ..
        } = &mut changed.event.action
        else {
            unreachable!()
        };
        candidates[0].action_id = id("different.action");
        *selected_action = id("different.action");
        reject_forecast(&mut j, changed);
        if amended == TimeBasis::WorldSim {
            j.append(retry).unwrap();
            assert_eq!(
                state(&j).state.decisions[1].candidates[0].predicted_completion_ms,
                None
            );
        } else {
            reject_forecast(&mut j, retry);
        }
    }
}
