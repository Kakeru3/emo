//! The registered trainer source is immutable. Narrow its general update type only at
//! a campaign boundary, where every scheduled window has at least one observed teacher.
use super::{Result, Window, denominators, training::Update};
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::value::RawValue;

fn valid_loss(loss: f32) -> bool {
    loss.is_finite() && loss >= 0.0
}

fn loss<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<Option<f32>, D::Error> {
    let token = <&RawValue>::deserialize(de)?.get();
    // Inspect the numeric mantissa before f32 can underflow to signed zero.
    let mantissa = token.split(['e', 'E']).next().unwrap_or(token);
    if mantissa.starts_with('-') && mantissa.bytes().any(|c| matches!(c, b'1'..=b'9')) {
        return Err(D::Error::custom("negative campaign loss"));
    }
    let value = token.parse::<f32>().map_err(D::Error::custom)?;
    if !valid_loss(value) {
        return Err(D::Error::custom(
            "campaign loss outside finite nonnegative f32",
        ));
    }
    Ok(Some(value))
}

// Bind the existing Update fields directly. The custom field reader requires a JSON
// number for every recorded window, including repeated updates in a child's prefix.
#[derive(Deserialize)]
#[serde(remote = "Update")]
struct Recorded {
    end_tick: u64,
    rows: usize,
    counts: [usize; 6],
    #[serde(deserialize_with = "loss")]
    loss: Option<f32>,
    optimizer_step: bool,
}

pub(super) fn read<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<Vec<Update>, D::Error> {
    #[derive(Deserialize)]
    struct Item(#[serde(deserialize_with = "Recorded::deserialize")] Update);
    Ok(Vec::<Item>::deserialize(de)?
        .into_iter()
        .map(|v| v.0)
        .collect())
}

pub(super) fn verify(w: Window, u: &Update, masks: &mut denominators::Replay) -> Result<()> {
    masks.verify(w, u.counts)?;
    if u.counts.iter().all(|&n| n == 0)
        || !u.optimizer_step
        || !u.loss.is_some_and(valid_loss)
        || u.end_tick != w.end
        || u.rows as u64 != w.end - w.start
    {
        return Err("incomplete campaign window or invalid optimizer update".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::campaign::Plan;

    #[test]
    fn numeric_contract_precedes_both_recording_and_admission() {
        let w = Plan::registered().unwrap().windows().unwrap()[0];
        let mut u = Update {
            end_tick: 200,
            rows: 200,
            counts: [1136, 28, 294, 0, 107, 387072],
            optimizer_step: true,
            loss: None,
        };
        for loss in [
            None,
            Some(-1.0),
            Some(-f32::from_bits(1)),
            Some(f32::NAN),
            Some(f32::INFINITY),
        ] {
            u.loss = loss;
            assert!(verify(w, &u, &mut denominators::Replay::default()).is_err());
        }
        for value in [0.0, -0.0, f32::from_bits(1), 1.0620344] {
            u.loss = Some(value);
            assert!(verify(w, &u, &mut denominators::Replay::default()).is_ok());
        }
        for (token, expected) in [
            ("-0e-500", Some(-0.0_f32)),
            ("-0", Some(-0.0)),
            ("1.4e-45", Some(f32::from_bits(1))),
            ("-1e-999", None),
            ("1e999", None),
            ("null", None),
            ("\"0\"", None),
        ] {
            let parsed = loss(&mut serde_json::Deserializer::from_str(token));
            assert_eq!(
                parsed.ok().flatten().map(f32::to_bits),
                expected.map(f32::to_bits)
            );
        }
    }
}
