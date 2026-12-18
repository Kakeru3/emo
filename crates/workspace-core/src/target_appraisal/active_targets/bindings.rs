//! Only constraints spanning targets. Each target's own validation, including
//! exact retransmissions and supplements, remains in State::step.
use super::*;

fn same_goals(a: &[ActiveGoal], b: &[ActiveGoal]) -> bool {
    a.len() == b.len()
        && a.iter().all(|g| {
            b.iter().any(|h| {
                g.terms == h.terms
                    && g.target == h.target
                    && g.priority == h.priority
                    && g.project == h.project
                    && g.expected_duration_ms == h.expected_duration_ms
            })
        })
}

pub(super) fn batch(prior: &Population, identity: &Identity, at: Stamp, rows: &[Cycle]) -> Result {
    let mut events = 0;
    let mut commitments = 0;
    let mut candidates = BTreeMap::new();
    let mut issued = false;
    let mut last = None;
    for (i, row) in rows.iter().enumerate() {
        check(Identity::from(&row.scope) == *identity, Error::Scope)?;
        check(row.at == at, Error::Clock)?;
        check(
            last.replace(&row.scope.target_ref) != Some(&row.scope.target_ref),
            Error::Collision,
        )?;
        events += row.observations.len() + row.recalls.len();
        commitments += row.commitments.len();
        check(
            events <= CAPACITY && commitments <= 4096 && row.goals.len() <= 8,
            Error::Capacity,
        )?;
        if i != 0 {
            check(same_goals(&rows[0].goals, &row.goals), Error::Contract)?;
        }
        if let Some(a) = &row.alternatives {
            if a.issue.is_some() {
                check(!issued, Error::Capacity)?;
                issued = true;
            }
            for c in &a.candidates {
                let constraints = (c.feasible, c.permitted, c.emergency_allowed);
                if let Some(old) = candidates.insert(&c.id, constraints) {
                    check(old == constraints, Error::Candidate)?;
                } else {
                    check(candidates.len() <= 12, Error::Capacity)?;
                    check(
                        !prior
                            .originals
                            .values()
                            .any(|s| s.candidate_ids.contains(&c.id)),
                        Error::Collision,
                    )?;
                }
            }
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Record(&'a str),
    // World ID, epoch and boot are already fixed on this individual.
    Stream(&'a str, &'a str, u64),
    Evidence(&'a str),
    Payload(&'a str),
    Action(&'a str),
    Prediction(&'a str),
    Commitment(&'a str),
    Outcome(&'a str),
    Recall(&'a str),
}

/// The application cursors in every original are cumulative, so rebuilding
/// this temporary index also covers pending, archived and restored records.
pub(super) fn owners(originals: &BTreeMap<String, State>) -> Result {
    let mut index = BTreeMap::new();
    let mut recalls = Vec::new();
    for (id, s) in originals {
        let mut bind = |key| {
            check(
                index.insert(key, id).is_none_or(|old| old == id),
                Error::Collision,
            )
        };
        for record in s.agreement_events.keys() {
            bind(Key::Record(record))?;
        }
        for applied in s.applied.values() {
            let o = &applied.observation;
            bind(Key::Record(&o.event_id))?;
            let stream = &o.stream;
            bind(Key::Stream(
                &stream.source_id,
                &stream.source_boot_id,
                stream.source_seq,
            ))?;
            bind(Key::Evidence(&o.evidence_ref))?;
            if let Some(feedback) = &o.feedback {
                bind(Key::Record(&feedback.record_id))?;
                bind(Key::Outcome(&feedback.outcome_id))?;
            }
            if let Some(response) = &o.response {
                bind(Key::Outcome(&response.outcome_id))?;
            }
        }
        for sample in s.physical.keys() {
            bind(Key::Evidence(sample))?;
        }
        for payload in &s.payload_ids {
            bind(Key::Payload(payload))?;
        }
        for (action, issue) in &s.issued {
            bind(Key::Action(action))?;
            bind(Key::Prediction(&issue.prediction.prediction_id))?;
        }
        for commitment in s.commitments.keys() {
            bind(Key::Commitment(commitment))?;
        }
        for (key, recall) in &s.recalled {
            bind(Key::Recall(key))?;
            recalls.push((&recall.episode, recall.at.time.ai_ms));
        }
    }
    recalls.sort_unstable();
    for pair in recalls.windows(2) {
        check(
            pair[0].0 != pair[1].0 || pair[1].1 - pair[0].1 >= 30_000,
            Error::Recall,
        )?;
    }
    Ok(())
}
