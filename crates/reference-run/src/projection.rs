//! Exact frame encodings. Only the two binary32 fields in these typed source
//! projections crossed a feature-dependent serde_json::Value boundary in v1.
use crate::Result;
use serde_json::{Value, json};
use value_formation::{
    ledger::ValueState,
    meaning::{SelectionTrace, Significance},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    LegacyWide,
    LegacyShort,
    Stable,
}
pub const V1: &str = "emo.reference-run.v1";
pub const V2: &str = "emo.reference-run.v2";

impl Encoding {
    pub fn format(self) -> &'static str {
        if self == Self::Stable { V2 } else { V1 }
    }
    pub fn allowed(format: &str) -> Result<&'static [Self]> {
        match format {
            V1 => Ok(&[Self::LegacyWide, Self::LegacyShort]),
            V2 | crate::research::FORMAT => Ok(&[Self::Stable]),
            _ => Err("unknown reference snapshot format".into()),
        }
    }

    fn weights(self, values: &[f32; 8]) -> Result<Value> {
        // The direct serde_json writer emits binary32's shortest decimal in
        // either build. These are bounded weights, within the fixed-point range
        // of both formatters. float_roundtrip retains their exact decimal read.
        if self == Self::LegacyShort {
            return Ok(serde_json::from_slice(&serde_json::to_vec(values)?)?);
        }
        Ok(serde_json::to_value(values.map(f64::from))?)
    }
    pub fn summary(self, state: &ValueState, meaning: Option<&Significance>) -> Result<Value> {
        let weights = self.weights(&state.learned_weights)?;
        let mut state = serde_json::to_value(state)?;
        // Values originate from typed core below, never from a reader's projection.
        // The caller supplies the field before its numeric representation is lost.
        state["learned_weights"] = weights;
        let mut summary = json!({"shelter_recovery_v1":meaning,"value_state":state});
        summary.sort_all_objects();
        Ok(summary)
    }
    pub fn trace(self, trace: &SelectionTrace) -> Result<Value> {
        let mut projected = serde_json::to_value(trace)?;
        projected["choice"]["previous_weights"] = self.weights(&trace.choice.previous_weights)?;
        projected.sort_all_objects();
        Ok(projected)
    }
}
