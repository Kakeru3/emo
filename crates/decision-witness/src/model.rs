use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Clock {
    pub world_ms: u64,
    pub ai_ms: u64,
}
impl Clock {
    pub fn le(self, other: Self) -> bool {
        self.world_ms <= other.world_ms && self.ai_ms <= other.ai_ms
    }
    pub fn before(self, other: Self) -> bool {
        self != other && self.le(other)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub agent_id: String,
    pub branch_id: String,
    pub run_id: String,
    pub world_id: String,
    pub world_epoch: u64,
    pub world_boot_id: String,
    pub commitment_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_generation: Option<u64>,
}
pub fn id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
}
pub fn roster(list: &[String]) -> Result<BTreeSet<String>> {
    let set = list.iter().cloned().collect::<BTreeSet<_>>();
    ensure!(
        !set.is_empty() && set.len() == list.len() && set.iter().all(|s| id(s)),
        "invalid party roster"
    );
    Ok(set)
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    pub deadline: Deadline,
    pub success: Milestone,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Deadline {
    pub time_basis: Basis,
    pub due_ms: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    WorldSim,
    AiLogical,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Milestone {
    MilestoneReached {
        #[serde(deserialize_with = "milestone_id")]
        milestone_id: String,
    },
}
fn milestone_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<String, D::Error> {
    let name = String::deserialize(deserializer)?;
    if !name
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        || !id(&name)
    {
        return Err(serde::de::Error::custom(
            "invalid native milestone identifier",
        ));
    }
    Ok(name)
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Charter {
    pub parent_ref: String,
    pub original_terms: Terms,
    pub roster: Vec<String>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    pub kind: String,
    pub format_version: u8,
    pub base_design: Option<String>,
    pub scope: Scope,
    pub keys: Option<BTreeMap<String, String>>,
    pub charter: Option<Charter>,
    pub receipts: Vec<Receipt>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub revision: u64,
    pub received: Clock,
    pub event: Box<RawValue>,
    pub proof: Option<Proof>,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub sha256: String,
    pub ed25519: String,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub scope: Scope,
    pub actor: String,
    pub origin: String,
    pub occurred: Clock,
    pub event_id: String,
    pub evidence_ref: String,
    pub action: Value,
}
#[derive(Debug)]
pub struct Original {
    pub event: Event,
    pub digest: String,
    pub revision: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vote {
    Assent,
    Decline,
    Defer,
    Withdraw,
}
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Statement {
    Proposal {
        parent_ref: String,
        original_terms: Terms,
        proposed_terms: Terms,
        roster: Vec<String>,
        policy: Option<String>,
    },
    Position {
        proposal_sha256: String,
        principal: String,
        vote: Vote,
    },
    Decision {
        read_revision: u64,
        readset_sha256: String,
        candidates: Vec<Candidate>,
        selected_action: String,
        archived_answer: Option<Value>,
    },
    Observation {
        subject_ref: String,
        description: String,
    },
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub action_id: String,
    pub feasible: bool,
    pub forecast_ref: String,
    pub predicted_completion_ms: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct Ballot {
    pub actor: String,
    pub id: String,
    pub clock: Clock,
    pub vote: Vote,
}
#[derive(Debug)]
pub struct BasisForProposal {
    pub parties: BTreeSet<String>,
    pub terms: Value,
    pub policy: Option<String>,
    pub reason: Option<String>,
}
pub const POLICY: &str = "direct-first-concurrence-v1";
