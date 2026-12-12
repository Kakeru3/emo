//! Read-only contrasts. None is a new delivery to a resident.
use super::*;
use resolve::{Episode, applied, compatible, resolved};
use value_formation::{
    ledger::{AxisDecision, RecordEntry},
    meaning::{Binding, ReferenceCore, Scene},
};

pub fn cross_scope(url: &str, p: &Profile, peer: &Profile, out: &Path) -> Result<()> {
    let mut store = Store::connect(url)?;
    let before = store.frame(scope(p), None)?.unwrap();
    let delivery = |store: &mut Store, p: &Profile| -> Result<Vec<u8>> {
        let record = store.outbox(scope(p), Some("action.x.2"))?.pop().unwrap();
        Ok(record.evidence.unwrap())
    };
    let own = delivery(&mut store, p)?;
    let other = delivery(&mut store, peer)?;
    let own_receipt: Receipt = serde_json::from_slice(&own)?;
    let other_receipt: Receipt = serde_json::from_slice(&other)?;
    assert_eq!(other_receipt.intent.agent, peer.setup.fresh.agent);
    assert_ne!(own_receipt.intent.agent, other_receipt.intent.agent);
    let mut matched = other_receipt.intent.clone();
    matched.agent = own_receipt.intent.agent.clone();
    assert_eq!(matched, own_receipt.intent);
    assert_eq!(own_receipt.after, other_receipt.after);
    check_receipt(&own_receipt.intent, &own)?;
    check_receipt(&other_receipt.intent, &other)?;
    let rejection = check_receipt(&own_receipt.intent, &other).unwrap_err();
    let after = store.frame(scope(p), None)?.unwrap();
    assert_eq!(before, after);
    save(
        out,
        "cross-scope",
        &json!({"direct_receipt_check":rejection.to_string(),"own":own_receipt,"foreign":other_receipt,
        "before":hex::encode(before.digest),"after":hex::encode(after.digest)}),
    )
}

pub fn bindings(
    prior: &ReferenceCore,
    saved: &ReferenceCore,
    issue: &Issue,
    e: &RecordEntry,
    out: &Path,
) -> Result<()> {
    let records = &e.record;
    let keys = &issue.targets;
    let before = prior.significance(&keys[1]).unwrap();
    assert!(!before.grounding.is_empty());
    let mut results = vec![];
    for count in [1, 2] {
        let mut copy = prior.clone();
        let bindings = keys[..count]
            .iter()
            .map(|k| Binding {
                record_id: records.record_id.clone(),
                axis: 0,
                destination: k.clone(),
                episode_ref: format!("episode.{}", issue.intent.request),
                episode_events: records.event_ids.clone(),
            })
            .collect::<Vec<_>>();
        copy.commit(
            e.received_sim_ms,
            std::slice::from_ref(records),
            &bindings,
            Scene {
                context: &keys[0].context,
                relevant_targets: &[],
                signals: &Default::default(),
                candidates: &[],
                incumbent: None,
            },
        )?;
        assert_eq!(copy.ledger(), saved.ledger());
        assert_eq!(
            copy.ledger().state().total_unique_credited_outcomes,
            prior.ledger().state().total_unique_credited_outcomes + 1
        );
        let left = copy.significance(&keys[0]).unwrap();
        let right = copy.significance(&keys[1]).unwrap();
        assert_eq!(Some(left), saved.significance(&keys[0]));
        assert_eq!(left.grounding.len(), before.grounding.len() + 1);
        if count == 1 {
            assert_eq!(right, before);
            assert_ne!(left.predicted_outcome, right.predicted_outcome);
        } else {
            assert_eq!(&copy, saved);
            assert_eq!(left, right);
        }
        results.push(
            json!({"bindings":bindings,"left":left,"right":right,"global":copy.ledger().state()}),
        );
    }
    save(
        out,
        "direct-bindings",
        &json!({"before":before,"prior_core_sha256":sha(&postcard::to_allocvec(prior)?),
        "intent":issue.intent,"result":e,"copies":results}),
    )
}

pub fn negatives(episodes: &[Episode], records: &[RecordEntry], out: &Path) -> Result<()> {
    let first = &episodes[0];
    let mut changed = first.clone();
    changed.events[0].sha256 = "0".repeat(64);
    let mut unrelated = first.clone();
    unrelated.grounding.episode_refs = ["episode.other".to_owned()].into();
    assert!(resolved(first, Some(first)));
    let mut rejected = vec![];
    for (why, case) in [
        ("missing", None),
        ("altered", Some(&changed)),
        ("swapped target", Some(&episodes[1])),
        ("other result", Some(&episodes[4])),
        ("unrelated", Some(&unrelated)),
    ] {
        assert!(!resolved(first, case));
        rejected.push(json!({"rejected":why,"candidate":case}));
    }
    let zero = records
        .iter()
        .find(|r| r.decisions[0] == AxisDecision::ZeroConfidence)
        .unwrap();
    let duplicate = records
        .iter()
        .find(|r| r.decisions[0] == AxisDecision::AlreadyCredited)
        .unwrap();
    assert!(zero.record.eligible[0]);
    assert!(!compatible(
        true,
        zero.record.measurements[0].as_ref().unwrap().confidence
    ));
    assert!(!applied(&duplicate.decisions[0], true));
    save(
        out,
        "direct-negatives",
        &json!({"reference":first,"invalid_index":rejected,
        "incompatible_with_05_if_requested_axis_were_eligible":zero,
        "rejected_duplicate_as_applied":duplicate}),
    )
}
