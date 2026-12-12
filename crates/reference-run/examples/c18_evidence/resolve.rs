//! Private trial index. The expected row is built from the pinned plan and
//! immutable sources. The observed row comes from the target record and ledger.
use persistence::digest;
use reference_run::credit::{Evidence, Intent, Reading, Receipt, Sample, Step};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use value_formation::{
    ledger::{AxisDecision, Method},
    meaning::{Grounding, TargetContext},
};

pub fn sha(bytes: &[u8]) -> String {
    hex::encode(digest(bytes))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub id: String,
    pub revision: i64,
    pub at: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Episode {
    pub intent: Intent,
    pub choice_frame: String,
    pub issue_sha256: String,
    pub destination: TargetContext,
    pub method: Method,
    pub receipt_sha256: String,
    pub events: Vec<Link>,
    pub grounding: Grounding,
}

pub fn source_matches(receipt: &Receipt, link: &Link, bytes: &[u8], step: Step) -> bool {
    let Ok(sample) = serde_json::from_slice::<Sample>(bytes) else {
        return false;
    };
    let request = &receipt.intent.request;
    let key = match step {
        Step::Receive(Reading::Low | Reading::Regular) => format!("result.{request}"),
        Step::Activity => format!("accept.{request}"),
        _ => return false,
    };
    sample.id == key
        && link.id == key
        && serde_json::to_vec(&sample).is_ok_and(|encoded| encoded == bytes)
        && sample.time == link.at
        && sample.step == step
        && link.revision > receipt.intent.revision
        && sha(bytes) == link.sha256
        && matches!(sample.evidence,Evidence::World(ref r) if r==receipt)
}

// Only these sources had become available when this axis was processed.
pub fn resolved(expected: &Episode, actual: Option<&Episode>) -> bool {
    let Some(row) = actual else { return false };
    let g = &row.grounding;
    let request = &row.intent.request;
    let count = match g.axis {
        0 => 1,
        6 => 2,
        _ => return false,
    };
    row == expected
        && row.events.len() == count
        && g.contract_ref == row.method.id
        && g.canonical == format!("outcome.{request}")
        && row.events[0].id == format!("result.{request}")
        && (count == 1 || row.events[1].id == format!("accept.{request}"))
        && row
            .events
            .windows(2)
            .all(|w| w[0].revision < w[1].revision && w[0].at < w[1].at)
        && row
            .events
            .iter()
            .map(|e| e.id.clone())
            .collect::<BTreeSet<_>>()
            == g.source_events
        && row.events.last().is_some_and(|e| {
            e.id == g.record_id && e.id == g.measurement_ref && e.at == g.received_sim_ms
        })
        && g.episode_refs == BTreeSet::from([format!("episode.{}", row.intent.request)])
}

// Check the positive-confidence condition in 05, independently of the
// resident's internal request. No conversion into a public 05/08 record.
pub fn compatible(eligible: bool, confidence: f64) -> bool {
    if eligible {
        confidence > 0. && confidence <= 1.
    } else {
        confidence == 0.
    }
}
pub fn applied(decision: &AxisDecision, claimed: bool) -> bool {
    claimed == (*decision == AxisDecision::Applied)
}
