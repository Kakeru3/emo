//! Offline protocol-777 observation reference. All inputs, capture handles and
//! diagnostics belong to the trusted synthetic host. Only a completed Bundle
//! crosses the resident boundary. No operation or delivery authority is issued.

mod host;
mod intake;
mod records;
pub mod reference;
pub mod sound;
mod terrain;

pub use intake::{Capture, capture, initial, sync};
pub use records::{Bundle, policy_digest};
pub use terrain::terrain;

const NAME: &str = "HearingResident";
const SELF_ID: i32 = 71;
const WORLD: &str = "minecraft:overworld";
const TIMES: [u64; 3] = [100, 102, 104];
