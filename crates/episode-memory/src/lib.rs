//! The durable coordinator and the local CLI use the same publication policy.
#[path = "verbal/authorized.rs"]
mod authorized;
mod issuer;
mod verbal;
pub use authorized::Authorized;
pub use verbal::{material, report};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
