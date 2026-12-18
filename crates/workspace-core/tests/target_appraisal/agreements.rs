//! T04p receipt projections. Pairs are (world ms, AI ms). Receipt order
//! constrains knowledge, not the occurrence order of different voters.
use super::*;

fn at(world_ms: u64, ai_ms: u64) -> Time {
    Time { world_ms, ai_ms }
}
fn record(id: &str, revision: u64, occurred: Time, received: Time) -> Receipt {
    Receipt {
        event_id: id.into(),
        revision,
        occurred,
        received,
    }
}
fn vote(by: &str, r: Receipt) -> Assent {
    Assent {
        by: by.into(),
        receipt: r,
    }
}
fn original() -> Commitment {
    let mut x = promise(1, terms("delivery", Basis::WorldSim, 1000), 1., None);
    x.counterparties.push("lee".into());
    x.required_authorizers.push("lee".into());
    let proof = x.agreement.as_mut().unwrap();
    proof.proposal = record("offer", 1, at(100, 50), at(100, 50));
    proof.assents = vec![vote("me", record("accept", 2, at(120, 60), at(180, 90)))];
    x
}
fn replacement() -> Commitment {
    let mut x = original();
    x.terms.revision = 2;
    x.read_revision = 7;
    x.terms.deadline.as_mut().unwrap().due_ms = 1400;
    x.agreement = Some(Agreement {
        terms: x.terms.clone(),
        proposed_by: "me".into(),
        proposal: record("ask", 3, at(700, 350), at(700, 350)),
        assents: vec![
            vote("me", record("self", 4, at(710, 355), at(710, 355))),
            vote("pat", record("pat", 5, at(750, 375), at(750, 375))),
            vote("lee", record("lee", 7, at(850, 425), at(1050, 525))),
        ],
    });
    x
}
fn row(t: u64, mut x: Commitment) -> Cycle {
    let mut c = blank(t);
    c.at.time.world_ms = [0, 200, 400, 600, 800, 950, 1100, 1300, 1350][t as usize];
    x.read_at = c.at.time;
    c.commitments.push(x);
    c
}
fn prior_read(mut x: Commitment) -> Appraiser {
    let mut a = engine();
    for (step, revision) in [(1, 2), (2, 2), (3, 2), (4, 5), (5, 6)] {
        x.read_revision = revision;
        a.advance(row(step, x.clone())).unwrap();
    }
    a
}
#[track_caller]
fn verify_gap(mut a: Appraiser, c: Cycle, gap: f64) {
    let mut b = reopen(&a);
    let s = a.advance(c.clone()).unwrap();
    assert_eq!(s, b.advance(c).unwrap());
    close(s.projection.current.values.obligation_gap, gap);
    assert_eq!(a.save().unwrap(), b.save().unwrap());
}

#[test]
fn ac4_initial_and_amended_proposals_allow_equal_occurrences_and_receipts() {
    let prior = prior_read(original());
    for initial in [true, false] {
        let (base, step, mut x, gap) = if initial {
            (engine(), 1, original(), 0.1)
        } else {
            (prior.clone(), 6, replacement(), 0.35)
        };
        let proof = x.agreement.as_mut().unwrap();
        // The answer may have been given before our local receipt of
        // the proposal. Distinct receipt revisions still order the pair.
        proof.proposal.received = proof.assents[0].receipt.received;
        let p = proof.proposal.occurred;
        for dw in -1..=1 {
            for da in -1..=1 {
                let mut trial = x.clone();
                trial.agreement.as_mut().unwrap().assents[0]
                    .receipt
                    .occurred = at(
                    p.world_ms.checked_add_signed(dw).unwrap(),
                    p.ai_ms.checked_add_signed(da).unwrap(),
                );
                let c = row(step, trial);
                if dw >= 0 && da >= 0 {
                    verify_gap(base.clone(), c, gap);
                } else {
                    reject(&mut reopen(&base), c, Error::Agreement);
                }
            }
        }
        for k in 0..4 {
            let mut trial = x.clone();
            let ag = trial.agreement.as_mut().unwrap();
            let r = &mut ag.assents[0].receipt;
            match k {
                0 => r.revision = ag.proposal.revision,
                1 => std::mem::swap(&mut r.revision, &mut ag.proposal.revision),
                2 => ag.proposal.received.world_ms += 1,
                _ => ag.proposal.received.ai_ms += 1,
            }
            reject(&mut reopen(&base), row(step, trial), Error::Agreement);
        }
    }
}

#[test]
fn ac1_ac4_ac7_parent_must_be_known_at_own_send_not_at_delivery() {
    let mut a = prior_read(original());
    for (t, who, valid) in [
        (at(160, 80), "me", false),
        (at(179, 90), "me", false),
        (at(180, 89), "me", false),
        (at(180, 90), "me", true),
        (at(181, 90), "me", true),
        (at(180, 91), "me", true),
        (at(160, 80), "pat", true),
        (at(120, 60), "pat", true),
        (at(119, 70), "pat", false),
        (at(140, 59), "pat", false),
    ] {
        let mut x = replacement();
        let ag = x.agreement.as_mut().unwrap();
        ag.proposed_by = who.into();
        ag.proposal.occurred = t;
        let c = row(6, x);
        if valid {
            verify_gap(a.clone(), c, 0.35);
        } else {
            reject(&mut a, c, Error::Agreement);
        }
    }

    // Include other valid input in the rejected transaction, then retry
    // that exact cycle with the corrected send time.
    let mut c = row(6, replacement());
    c.alternatives = issuing(6).alternatives;
    c.alternatives.as_mut().unwrap().origin.at = c.at;
    c.observations.push(body(1, 77));
    let mut other = promise(6, terms("other", Basis::WorldSim, 1500), 0., None);
    other.read_at = c.at.time;
    c.commitments.insert(0, other);
    let mut premature = c.clone();
    premature.commitments[1]
        .agreement
        .as_mut()
        .unwrap()
        .proposal
        .occurred = at(179, 90);
    a = reopen(&a);
    reject(&mut a, premature, Error::Agreement);
    assert!(a.state().issued.is_empty() && a.state().applied.is_empty());
    assert!(!a.state().commitments.contains_key("other"));
    assert_eq!(a.state().commitments["delivery"].terms.revision, 1);
    verify_gap(a, c, 0.35);
}

#[test]
fn ac4_ac7_pending_and_skipped_cycles_do_not_erase_last_certified_parent() {
    for standing in [Standing::Censored, Standing::Indeterminate] {
        let mut a = engine();
        a.advance(row(1, original())).unwrap();
        for t in 2..=4 {
            a.advance(blank(t)).unwrap();
        }
        let mut waiting = replacement();
        waiting.read_revision = 6;
        waiting.agreement = None;
        waiting.standing = standing;
        let s = a.advance(row(5, waiting)).unwrap();
        assert_eq!(s.audit.obligations[0].status, GapStatus::Pending);
        let mut b = reopen(&a);
        let mut bad = replacement();
        bad.agreement.as_mut().unwrap().proposal.occurred = at(160, 80);
        reject(&mut b, row(6, bad), Error::Agreement);
        let mut no_new_vote = replacement();
        no_new_vote.agreement.as_mut().unwrap().assents[2]
            .receipt
            .revision = 6;
        reject(&mut b, row(6, no_new_vote.clone()), Error::Agreement);
        // The receipt now fits the previous read, but still cannot
        // establish a change without a new vote after revision 6.
        no_new_vote.agreement.as_mut().unwrap().assents[2]
            .receipt
            .received = at(950, 500);
        reject(&mut b, row(6, no_new_vote), Error::Agreement);
        let c = row(6, replacement());
        a.advance(c.clone()).unwrap();
        b.advance(c).unwrap();
        assert_eq!(a.save().unwrap(), b.save().unwrap());
        close(b.state().projection.current.values.obligation_gap, 0.35);
    }
}

#[test]
fn ac4_multiple_authorizers_and_first_read_of_a_later_version() {
    let mut a = engine();
    for t in 1..6 {
        a.advance(blank(t)).unwrap();
    }
    // No projection of v1. The last receipt (Lee) is deliberately not
    // the last item in the list. Two votes have crossed occurrence clocks.
    let mut parent = replacement();
    let proof = parent.agreement.as_mut().unwrap();
    proof.assents[2].receipt.occurred = at(740, 420);
    proof.assents.reverse();
    a.advance(row(6, parent)).unwrap();

    let mut next = replacement();
    next.terms.revision = 3;
    next.terms.deadline.as_mut().unwrap().due_ms = 2000;
    next.read_revision = 12;
    next.agreement = Some(Agreement {
        terms: next.terms.clone(),
        proposed_by: "me".into(),
        proposal: record("new", 8, at(1050, 525), at(1100, 550)),
        assents: vec![
            vote("me", record("own.3", 9, at(1100, 550), at(1120, 560))),
            vote("pat", record("pat.3", 10, at(1150, 575), at(1200, 600))),
            vote("lee", record("lee.3", 12, at(1200, 600), at(1250, 625))),
        ],
    });
    for when in [at(1049, 525), at(1050, 524)] {
        let mut bad = next.clone();
        bad.agreement.as_mut().unwrap().proposal.occurred = when;
        reject(&mut a, row(7, bad), Error::Agreement);
    }
    // v1 and v3 both have deadline 2000. The unseen v2 used 1400.
    // Comparing v3 to v1 cannot establish that the change was a no-op.
    let mut sparse = engine();
    let mut first = original();
    first.terms.deadline = next.terms.deadline;
    first.agreement.as_mut().unwrap().terms = first.terms.clone();
    sparse.advance(row(1, first)).unwrap();
    for t in 2..=6 {
        sparse.advance(blank(t)).unwrap();
    }
    verify_gap(sparse, row(7, next.clone()), 0.15);
    verify_gap(a, row(7, next), 0.15);
}

#[test]
fn ac4_replace_changes_the_predicate_or_deadline_and_requires_every_listed_vote() {
    let mut first = original();
    first.required_authorizers.remove(0);
    first.terms.deadline.as_mut().unwrap().due_ms = 1400;
    first.agreement.as_mut().unwrap().terms = first.terms.clone();
    let mut a = prior_read(first);
    let mut unchanged = replacement();
    unchanged.required_authorizers.remove(0);
    unchanged.agreement.as_mut().unwrap().assents.remove(0);
    reject(&mut a, row(6, unchanged.clone()), Error::Agreement);
    let mut cancelled = unchanged.clone();
    cancelled.read_revision = 8;
    cancelled.standing =
        Standing::CancelledByAgreement(record("closed", 8, at(1060, 530), at(1080, 540)));
    verify_gap(a.clone(), row(6, cancelled), 0.);
    let mut revised = unchanged;
    revised.terms.success = "different".into();
    let proof = revised.agreement.as_mut().unwrap();
    proof.terms = revised.terms.clone();
    proof.proposed_by = "pat".into();
    let mut missing = revised.clone();
    missing.agreement.as_mut().unwrap().assents.remove(0);
    reject(&mut a, row(6, missing), Error::Agreement);
    verify_gap(a, row(6, revised), 0.35);
}

#[test]
fn ac4_a_miss_needs_an_effective_deadline_and_a_later_finding() {
    let mut a = engine();
    for (basis, start, end) in [(Basis::AiLogical, 2, 3), (Basis::WorldSim, 20, 30)] {
        let mut x = promise(1, terms("small", basis, start), 1., None);
        x.agreement.as_mut().unwrap().assents[0].receipt = record("yes", 2, at(20, 2), at(20, 2));
        x.read_revision = 3;
        x.standing = Standing::MissedConfirmed(record("miss", 3, at(30, 3), at(30, 3)));
        for invalid in [start - 1, end, end + 1] {
            let mut bad = x.clone();
            bad.terms.deadline.as_mut().unwrap().due_ms = invalid;
            bad.agreement.as_mut().unwrap().terms = bad.terms.clone();
            reject(&mut a, row(1, bad), Error::Agreement);
        }
        verify_gap(a.clone(), row(1, x.clone()), 0.);
        x.standing = Standing::OverdueUnknown;
        verify_gap(a.clone(), row(1, x), 0.5);
    }
}

fn after_miss(basis: Basis) -> Appraiser {
    let mut x = original();
    x.terms.deadline = Some(Deadline {
        time_basis: basis,
        due_ms: match basis {
            Basis::WorldSim => 1000,
            Basis::AiLogical => 500,
        },
    });
    x.agreement.as_mut().unwrap().terms = x.terms.clone();
    let mut a = prior_read(x.clone());
    x.read_revision = 9;
    x.standing = Standing::MissedConfirmed(record("miss", 8, at(1011, 506), at(1020, 560)));
    let s = a.advance(row(6, x)).unwrap();
    assert_eq!(s.audit.obligations[0].status, GapStatus::Excluded);
    a
}

fn late(when: Time) -> Commitment {
    let mut x = replacement();
    x.read_revision = 10;
    x.agreement.as_mut().unwrap().assents[2].receipt = record("late", 10, when, at(1300, 650));
    x
}

#[test]
fn ac4_ac7_miss_stays_on_old_terms_and_only_a_strictly_later_version_can_apply() {
    for basis in [Basis::WorldSim, Basis::AiLogical] {
        let mut a = reopen(&after_miss(basis));
        let mut rewritten = a.state().commitments["delivery"].clone();
        rewritten.read_revision = 10;
        rewritten.standing = Standing::OverdueUnknown;
        reject(&mut a, row(7, rewritten), Error::Agreement);
        for when in match basis {
            Basis::WorldSim => [at(1000, 575), at(999, 575)],
            Basis::AiLogical => [at(1150, 500), at(1150, 499)],
        } {
            reject(&mut a, row(7, late(when)), Error::Agreement);
        }
        // Occurrence may precede the old finding. It must follow the deadline.
        verify_gap(a.clone(), row(7, late(at(1001, 501))), 0.45);
        let mut b = reopen(&a);
        let c = row(7, late(at(1150, 575)));
        let s = a.advance(c.clone()).unwrap();
        assert_eq!(s, b.advance(c).unwrap());
        assert_eq!(s.audit.obligations.len(), 1);
        assert_eq!(s.audit.obligations[0].terms.revision, 2);
        close(s.projection.current.values.obligation_gap, 0.45);
        assert!(matches!(
            a.inputs()[5].commitments[0].standing,
            Standing::MissedConfirmed(_)
        ));
        assert_eq!(a.save().unwrap(), b.save().unwrap());
    }
}

#[test]
fn ac4_receipt_order_crossed_votes_and_closed_parents() {
    let mut a = after_miss(Basis::WorldSim);
    // A vote may arrive after the previous decision, but the same
    // commitment's receipt numbers and receipt clocks cannot conflict.
    for when in [at(1019, 600), at(1100, 559)] {
        let mut bad = late(at(1001, 501));
        bad.agreement.as_mut().unwrap().assents[2].receipt.received = when;
        reject(&mut a, row(7, bad), Error::Agreement);
    }
    let mut collision = late(at(1150, 575));
    collision.agreement.as_mut().unwrap().assents[1]
        .receipt
        .revision = 8;
    reject(&mut a, row(7, collision), Error::Agreement);

    // These receipts are later than both reads at revisions 5 and 6.
    // Even a start strictly after the old deadline cannot fix that.
    let mut inconsistent = late(at(1150, 540));
    let votes = &mut inconsistent.agreement.as_mut().unwrap().assents;
    votes[0].receipt = record("self", 4, at(990, 555), at(1005, 558));
    votes[1].receipt.received = at(1006, 559);
    reject(&mut a, row(7, inconsistent.clone()), Error::Agreement);
    inconsistent.agreement.as_mut().unwrap().assents[0]
        .receipt
        .occurred = at(1001, 555);
    reject(&mut a, row(7, inconsistent), Error::Agreement);

    // Either of two crossed votes may finish the agreement. One of
    // those would invalidate the old deadline at world 1000 or earlier.
    // The self vote was received after revision 6, before the finding.
    for world in [990, 1000, 1001] {
        let mut crossed = late(at(1150, 540));
        crossed.agreement.as_mut().unwrap().assents[0].receipt =
            record("self", 7, at(world, 555), at(1005, 558));
        if world <= 1000 {
            reject(&mut a, row(7, crossed), Error::Agreement);
        } else {
            verify_gap(a.clone(), row(7, crossed), 0.45);
        }
    }

    let end = record("closed", 8, at(970, 485), at(1020, 510));
    for standing in [
        Standing::Fulfilled(end.clone()),
        Standing::CancelledByAgreement(end),
    ] {
        let mut a = prior_read(original());
        let mut x = original();
        x.read_revision = 9;
        x.standing = standing;
        a.advance(row(6, x)).unwrap();
        reject(&mut a, row(7, late(at(1150, 575))), Error::Agreement);
    }
}

// Revisions 3, 4 and 5 are the proposal and two votes that only become
// visible in the projection after the final vote at revision 7.
fn reveal(first: u64, received: Time) -> Cycle {
    let mut x = replacement();
    let g = x.agreement.as_mut().unwrap();
    for r in std::iter::once(&mut g.proposal).chain(g.assents.iter_mut().map(|a| &mut a.receipt)) {
        if (first..=5).contains(&r.revision) {
            r.received = received;
        }
    }
    g.assents.reverse();
    row(6, x)
}

fn reads(four: Commitment, five: Option<Commitment>) -> Appraiser {
    let mut a = engine();
    for t in 1..=3 {
        a.advance(blank(t)).unwrap();
    }
    a.advance(row(4, four)).unwrap();
    a.advance(five.map_or_else(|| blank(5), |x| row(5, x)))
        .unwrap();
    a
}

#[test]
fn ac4_ac7_first_covering_read_limits_later_disclosure_in_both_clocks() {
    let mut counts = [0, 0];
    for cut in 2..=5 {
        let mut old = original();
        old.read_revision = cut;
        let mut next = original();
        next.read_revision = 6;
        let base = reads(old, Some(next));
        // The read at (950, 500) always fits. The read at (800, 400)
        // covers only the records through 'cut', even when a later
        // revision was physically received before this earlier read.
        for first in 3..=5 {
            for world in 799..=801 {
                for ai in 399..=401 {
                    let c = reveal(first, at(world, ai));
                    if first > cut || (world <= 800 && ai <= 400) {
                        verify_gap(base.clone(), c, 0.35);
                        counts[0] += 1;
                    } else {
                        reject(&mut base.clone(), c.clone(), Error::Agreement);
                        reject(&mut reopen(&base), c, Error::Agreement);
                        counts[1] += 1;
                    }
                }
            }
        }
    }
    assert_eq!(counts, [78, 30]);
}

#[test]
fn ac4_pending_repeated_omitted_and_unrelated_reads() {
    let mut old = original();
    old.read_revision = 6;
    let mut undated = old.clone();
    undated.terms.deadline = None;
    undated.agreement.as_mut().unwrap().terms = undated.terms.clone();
    undated.importance = 0.;
    let mut waiting = replacement();
    waiting.read_revision = 6;
    waiting.agreement = None;
    waiting.standing = Standing::Censored;
    let mut unknown = waiting.clone();
    unknown.standing = Standing::Indeterminate;
    for mut a in [
        reads(old.clone(), Some(old.clone())),
        reads(old.clone(), None),
        reads(undated, None),
        reads(waiting.clone(), Some(waiting)),
        reads(unknown, None),
    ] {
        // 5 is strictly below the read revision 6. The read remains
        // binding even when there was no effective obligation or proof.
        for when in [at(801, 400), at(800, 401)] {
            reject(&mut a, reveal(5, when), Error::Agreement);
            reject(&mut reopen(&a), reveal(5, when), Error::Agreement);
        }
        verify_gap(a, reveal(5, at(800, 400)), 0.35);
    }
    let mut unrelated = promise(4, terms("other", Basis::WorldSim, 1500), 1., None);
    unrelated.read_revision = 7;
    let a = reads(unrelated, Some(old));
    verify_gap(a, reveal(3, at(801, 401)), 0.35);
}

#[test]
fn ac4_initial_offer_and_disposition_obey_their_own_receipt_bounds() {
    // The first read includes an offer but no subsequent acceptance.
    let mut pending = original();
    pending.read_revision = 1;
    pending.agreement = None;
    pending.standing = Standing::Indeterminate;
    let mut a = engine();
    a.advance(row(1, pending)).unwrap();
    let mut initial = original();
    let proof = initial.agreement.as_mut().unwrap();
    proof.proposal.received = at(200, 100);
    proof.assents[0].receipt.received = at(300, 150);
    for when in [at(201, 100), at(200, 101)] {
        let mut bad = initial.clone();
        bad.agreement.as_mut().unwrap().proposal.received = when;
        reject(&mut a, row(2, bad), Error::Agreement);
    }
    verify_gap(a, row(2, initial), 0.2);

    let mut old = original();
    old.read_revision = 5;
    let mut a = reads(old, None);
    let end = |revision, received| {
        let mut x = original();
        x.read_revision = 6;
        x.standing = Standing::Fulfilled(record("done", revision, at(760, 380), received));
        row(6, x)
    };
    // A new disposition cannot already have been in the active read.
    reject(&mut a, end(5, at(800, 400)), Error::Agreement);
    for when in [at(1101, 600), at(1100, 601)] {
        reject(&mut a, end(6, when), Error::Agreement);
    }
    for when in [at(799, 399), at(800, 400), at(1100, 600)] {
        verify_gap(a.clone(), end(6, when), 0.);
    }
}

#[test]
fn ac1_ac4_ac7_late_contradiction_aborts_the_batch_and_snapshot_replay() {
    let mut a = prior_read(original());
    let mut b = reopen(&a);
    let mut c = reveal(5, at(800, 400));
    c.alternatives = issuing(6).alternatives;
    c.alternatives.as_mut().unwrap().origin.at = c.at;
    c.observations.push(body(1, 77));
    let mut other = promise(6, terms("other", Basis::WorldSim, 1500), 0., None);
    other.read_at = c.at.time;
    c.commitments.insert(0, other);
    let mut bad = c.clone();
    let pat = &mut bad.commitments[1].agreement.as_mut().unwrap().assents[1].receipt;
    assert_eq!(pat.revision, 5);
    let original = serde_json::to_string(pat).unwrap();
    pat.received.world_ms += 1;
    let changed = serde_json::to_string(pat).unwrap();
    reject(&mut a, bad.clone(), Error::Agreement);
    reject(&mut b, bad, Error::Agreement);
    assert!(a.state().issued.is_empty() && a.state().applied.is_empty());
    assert!(!a.state().commitments.contains_key("other"));
    assert_eq!(a.state().at.time, at(950, 500));
    let s = a.advance(c.clone()).unwrap();
    assert_eq!(s, b.advance(c).unwrap());
    close(s.projection.current.values.obligation_gap, 0.35);
    assert_eq!(s.issued.len(), 1);
    assert_eq!(s.applied.len(), 1);
    assert!(s.commitments.contains_key("other"));
    assert_eq!(a.save().unwrap(), b.save().unwrap());

    // Change the receipt everywhere, including the journal and the stored
    // bindings. A matching outer digest still cannot authorize that read.
    let (mut anchor, bytes) = a.save().unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let altered = text.replace(&original, &changed);
    assert_ne!(altered, text);
    anchor.sha256 = persistence::digest(altered.as_bytes());
    assert_eq!(
        Appraiser::restore(&anchor, altered.as_bytes()).unwrap_err(),
        Error::Agreement
    );
}
