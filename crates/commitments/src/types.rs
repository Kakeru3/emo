use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Id(String);

impl TryFrom<String> for Id {
    type Error = Error;
    fn try_from(value: String) -> Result<Self> {
        let bytes = value.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 128
            || !bytes[0].is_ascii_alphanumeric()
            || !bytes
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(c))
        {
            return Err(Error::Invalid("invalid v2 identifier"));
        }
        Ok(Self(value))
    }
}
impl Id {
    pub fn new(value: &str) -> Result<Self> {
        Self::try_from(value.to_owned())
    }
}
impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub agent_id: Id,
    pub branch_id: Id,
    pub run_id: Id,
    pub world_id: Id,
    pub world_epoch: u64,
    pub world_boot_id: Id,
    pub commitment_id: Id,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// `Ord` is only a storage key. Use the product order for occurrence chronology.
pub struct Clock {
    pub world_ms: u64,
    pub ai_ms: u64,
}
impl Clock {
    pub(crate) fn le(self, other: Self) -> bool {
        self.world_ms <= other.world_ms && self.ai_ms <= other.ai_ms
    }
    /// Occurrence order within the recorded world generation; equal/crossed clocks are not earlier.
    pub(crate) fn strictly_before(self, other: Self) -> bool {
        self != other && self.le(other)
    }
    pub(crate) fn valid(self) -> bool {
        self.world_ms <= MAX_SAFE && self.ai_ms <= MAX_SAFE
    }
    pub fn on(self, basis: TimeBasis) -> u64 {
        match basis {
            TimeBasis::WorldSim => self.world_ms,
            TimeBasis::AiLogical => self.ai_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeBasis {
    WorldSim,
    AiLogical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deadline {
    pub time_basis: TimeBasis,
    pub due_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Predicate {
    MilestoneReached { milestone_id: Id },
}
impl Predicate {
    pub fn milestone(&self) -> &Id {
        let Self::MilestoneReached { milestone_id } = self;
        milestone_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    pub deadline: Deadline,
    pub success: Predicate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Replace { terms: Terms },
    Cancel {},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vote {
    Assent,
    Decline,
    Defer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    AgentObservation,
    OwnSendReceipt,
    DecisionTrace,
    ObservationGap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub promisor: Id,
    pub counterparties: Vec<Id>,
    pub required_authorizers: Vec<Id>,
    pub terms: Terms,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub action_id: Id,
    pub feasible: bool,
    pub forecast_ref: Id,
    /// On the time basis of the decision's named terms revision. None means unavailable.
    pub predicted_completion_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    Unknown,
    Censored,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Offer {
        offer: Offer,
    },
    RespondToOffer {
        offer_event: Id,
        terms: Terms,
        vote: Vote,
    },
    Propose {
        base_revision: u64,
        required_authorizers: Vec<Id>,
        change: Change,
    },
    Respond {
        proposal_event: Id,
        base_revision: u64,
        change: Change,
        vote: Vote,
    },
    Decide {
        read_revision: u64,
        terms_revision: u64,
        candidates: Vec<Candidate>,
        selected_action: Id,
    },
    ObserveMilestone {
        terms_revision: u64,
        milestone_id: Id,
        action_id: Id,
    },
    ConfirmMiss {
        terms_revision: u64,
        milestone_id: Id,
        feasibility_ref: Id,
        nonfulfilment_ref: Id,
    },
    Gap {
        terms_revision: u64,
        reason: Gap,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub scope: Scope,
    pub event_id: Id,
    pub actor: Id,
    pub occurred: Clock,
    pub origin: Origin,
    pub evidence_ref: Id,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub revision: u64,
    pub received: Clock,
    pub event: Event,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Archive {
    pub format_version: u8,
    pub kind: String,
    pub base_design: String,
    pub scope: Scope,
    pub receipts: Vec<Receipt>,
}
