//! Black-box controls for D-T08z-01. No external services or binaries.
use emo_workspace_core::target_appraisal::*;
#[path = "target_appraisal/fixtures.rs"]
mod fixtures;
use fixtures::*;
#[path = "target_appraisal/agreements.rs"]
mod agreements;
#[path = "target_appraisal/bindings.rs"]
mod bindings;
#[path = "target_appraisal/comparisons.rs"]
mod comparisons;
#[path = "target_appraisal/conditions.rs"]
mod conditions;
#[path = "target_appraisal/numeric.rs"]
mod numeric;
#[path = "target_appraisal/recovery.rs"]
mod recovery;
