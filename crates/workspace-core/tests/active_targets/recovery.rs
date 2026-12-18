use super::*;

fn rows(t: u64) -> Vec<Cycle> {
    match t {
        1 => {
            let mut x = row(1, "x");
            x.observations.push(negative_response(1, "x", 9));
            vec![first(), x]
        }
        2 => {
            let mut c = blank(2);
            c.recalls.push(recall(2, 1));
            vec![c]
        }
        3 => group(3, 0..64),
        12 | 13 => {
            let mut c = blank(t);
            c.observations.push(late(3));
            vec![c]
        }
        14 => vec![row(14, "x")],
        _ => vec![],
    }
}

#[test]
fn ac7_before_during_and_after_eviction_and_application() {
    let mut uninterrupted = individual();
    let mut resumed = Vec::new();
    for t in 1..=14 {
        advance(&mut uninterrupted, t, rows(t));
        let reference = uninterrupted.save().unwrap();
        for branch in &mut resumed {
            if t == 12 {
                let mut bad = rows(12);
                bad[0].observations[0].stream.source_seq = 9;
                deny(branch, blank(12).at, bad, Error::Collision);
            }
            advance(branch, t, rows(t));
            assert_eq!(branch.state(), uninterrupted.state());
            assert_eq!(branch.journal(), uninterrupted.journal());
            assert_eq!(branch.save().unwrap(), reference);
        }
        if [2, 11, 12].contains(&t) {
            let state = uninterrupted.state();
            assert_eq!(state.archived.iter().any(|id| id == "pat"), t == 11);
            assert_eq!(
                state.originals["pat"].issued["act.1"]
                    .comparison_time
                    .is_some(),
                t == 12
            );
            resumed.push(restored(&uninterrupted));
        }
    }
    let pat = &uninterrupted.state().originals["pat"];
    assert_eq!(pat.applied.len(), 2);
    assert_eq!(pat.recalled.len(), 1);
    assert_eq!(pat.audit.impulse, [0.; 12]);
    assert_eq!(pat.audit.deliveries[0].first_at, blank(12).at);
}

#[test]
fn ac7_independent_anchor_and_rehashed_semantic_corruption() {
    let mut a = individual();
    for t in 1..=3 {
        advance(&mut a, t, rows(t));
    }
    let (anchor, bytes) = a.save().unwrap();
    for i in 0..7 {
        let mut bad = anchor.clone();
        match i {
            0 => bad.format.push('x'),
            1 => bad.identity.branch_id.push('x'),
            2 => bad.identity.embodiment_epoch += 1,
            3 => bad.profile_sha256[0] ^= 1,
            4 => bad.at.time.world_ms += 1,
            5 => bad.at.core_step += 1,
            _ => bad.at.revision += 1,
        }
        assert_eq!(
            ActiveTargets::restore(&bad, &bytes).unwrap_err(),
            Error::Snapshot
        );
    }
    assert_eq!(
        ActiveTargets::restore(&anchor, &bytes[1..]).unwrap_err(),
        Error::Digest
    );
    let canonical = String::from_utf8(bytes).unwrap();
    let corrupt = |serialized: String, error| {
        assert_ne!(serialized, canonical);
        let mut bad = anchor.clone();
        bad.sha256 = persistence::digest(serialized.as_bytes());
        assert_eq!(
            ActiveTargets::restore(&bad, serialized.as_bytes()).unwrap_err(),
            error
        );
    };
    let state = serde_json::to_string(a.state()).unwrap();
    assert_eq!(canonical.matches(&state).count(), 1);
    for i in 0..10 {
        let mut altered = a.state().clone();
        let pat = altered.originals.get_mut("pat").unwrap();
        match i {
            0 => {
                altered.originals.remove("pat");
            }
            1 => altered.archived.push("t00".into()),
            2 => altered.archived.push("pat".into()),
            3 => pat.at.time.ai_ms += 1,
            4 => pat.projection.slow.values.relevance = 0.9,
            5 => pat.issued.get_mut("act.1").unwrap().value_event = Some("e1".into()),
            6 => pat.applied.clear(),
            7 => pat.recalled.clear(),
            8 => altered.active[0].mid.confidence.obligation_gap = 0.5,
            _ => altered.weights.swap(0, 4),
        }
        corrupt(
            canonical.replacen(&state, &serde_json::to_string(&altered).unwrap(), 1),
            Error::Snapshot,
        );
    }
    // Preserve all unrelated fields and JSON ordering. A validation-specific
    // error shows that these reach replay, before the final byte comparison.
    let journal = serde_json::to_string(a.journal()).unwrap();
    for (old, new, why) in [
        (r#""source_seq":9"#, r#""source_seq":1"#, Error::Collision),
        (
            r#""source_seq":9"#,
            r#""source_seq":9007199254740992"#,
            Error::Range,
        ),
        (
            r#""provenance":"Observed""#,
            r#""provenance":"Asserted""#,
            Error::Provenance,
        ),
        (
            r#""importance":1.0"#,
            r#""importance":0.0"#,
            Error::Snapshot,
        ),
    ] {
        let changed = journal.replacen(old, new, 1);
        corrupt(canonical.replacen(&journal, &changed, 1), why);
    }
    let original = serde_json::to_string(&a.state().originals["pat"]).unwrap();
    corrupt(
        canonical.replacen(
            r#""originals":{"pat":"#,
            &format!(r#""originals":{{"pat":{original},"pat":"#),
            1,
        ),
        Error::Snapshot,
    );
    corrupt(
        canonical.replacen('{', r#"{"extra":0,"#, 1),
        Error::Snapshot,
    );
    corrupt(
        canonical.replacen(r#""format":"#, r#""format":"old","format":"#, 1),
        Error::Snapshot,
    );
    corrupt(
        canonical.replacen(&anchor.format, "obsolete", 1),
        Error::Snapshot,
    );
    restored(&a);
}
