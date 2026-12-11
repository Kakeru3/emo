use serde::{Deserialize, Serialize};
use serde_json::Number;

// Canonical v2 validation runs before decoding this representation.
#[derive(Deserialize, Serialize)]
pub struct Annotation {
    pub schema_version: u8,
    pub kind: String,
    pub record_id: String,
    pub identity: Identity,
    pub source: Stream,
    pub author_id: String,
    pub revision_start: u64,
    pub revision_end: u64,
    pub label_text: String,
    pub explanation: String,
    pub confidence: Option<Number>,
    pub evidence_refs: Vec<String>,
    pub created_at: String,
    pub supersedes: Option<String>,
    pub used_as_training_target_by_default: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Identity {
    agent_id: String,
    branch_id: String,
    run_id: String,
}

#[derive(Deserialize, Serialize)]
pub struct Stream {
    source_id: String,
    source_boot_id: String,
    source_seq: u64,
}
