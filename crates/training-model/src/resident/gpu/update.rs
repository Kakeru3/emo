//! GPU checkpoints always describe a complete observed update.
use super::{COUNTS, training::Update};
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::value::RawValue;

pub(super) fn valid(update: &Update, tick: u64) -> bool {
    let expected = match tick {
        400 => COUNTS[0],
        600 => COUNTS[1],
        _ => return false,
    };
    update.end_tick == tick
        && update.counts == expected
        && update.rows == 200
        && update.optimizer_step
        && update
            .loss
            .is_some_and(|loss| loss.is_finite() && loss >= 0.0)
}

pub(super) fn decode<'de, D: Deserializer<'de>>(de: D) -> Result<Update, D::Error> {
    // Retain the original JSON token. Even f64 would round -1e-999 to -0.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire<'a> {
        end_tick: u64,
        rows: usize,
        counts: [usize; 6],
        #[serde(borrow)]
        loss: &'a RawValue,
        optimizer_step: bool,
    }
    let raw = <&RawValue>::deserialize(de)?.get();
    if !raw.starts_with('{') {
        return Err(D::Error::custom("expected GPU update object"));
    }
    let item: Wire = serde_json::from_str(raw).map_err(D::Error::custom)?;
    let token = item.loss.get();
    if token.starts_with('-')
        && token
            .bytes()
            .take_while(|b| !matches!(b, b'e' | b'E'))
            .any(|b| matches!(b, b'1'..=b'9'))
    {
        return Err(D::Error::custom("negative GPU update loss"));
    }
    let loss: f32 = serde_json::from_str(token).map_err(D::Error::custom)?;
    Ok(Update {
        end_tick: item.end_tick,
        rows: item.rows,
        counts: item.counts,
        loss: Some(loss),
        optimizer_step: item.optimizer_step,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(fields: &str) -> Result<Update, serde_json::Error> {
        let text =
            format!(r#"{{"end_tick":400,"rows":200,"counts":[1877,43,461,6,98,387072],{fields}}}"#);
        let mut de = serde_json::Deserializer::from_str(&text);
        decode(&mut de)
    }

    fn loss(token: &str) -> Result<Update, serde_json::Error> {
        read(&format!(r#""loss":{token},"optimizer_step":true"#))
    }

    #[test]
    fn signed_zero_is_valid_and_stays_signed() {
        for (token, expected) in [
            ("0", 0.0_f32),
            ("-0.0", -0.0),
            ("-0e-500", -0.0),
            ("-0.00E+19", -0.0),
            ("1.401298464324817e-45", f32::from_bits(1)),
            ("1.021329", 1.021329),
        ] {
            let item = loss(token).unwrap();
            assert!(valid(&item, 400), "{token}");
            assert_eq!(item.loss.unwrap().to_bits(), expected.to_bits(), "{token}");
        }
    }

    #[test]
    fn reject_negative_nonzero_before_rounding_and_malformed_wire_fields() {
        for token in [
            "-1.401298464324817e-45",
            "-1.021329",
            "-1e-99",
            "-1e-999",
            "-0.0001E-999",
        ] {
            assert!(
                loss(token)
                    .unwrap_err()
                    .to_string()
                    .contains("negative GPU update loss"),
                "{token}"
            );
        }
        for token in ["1e999", "null", "true", r#""0""#, "[]", "{}", "1e40"] {
            assert!(!loss(token).is_ok_and(|item| valid(&item, 400)), "{token}");
        }
        for fields in [
            r#""optimizer_step":true"#,
            r#""optimizer_step":true,"loss":0,"loss":1"#,
            r#""optimizer_step":true,"loss":1,"lo\u0073s":1"#,
            r#""optimizer_step":false,"loss":0"#,
            r#""optimizer_step":true,"loss":0,"extra":1"#,
        ] {
            assert!(
                !read(fields).is_ok_and(|item| valid(&item, 400)),
                "{fields}"
            );
        }
    }

    #[test]
    fn live_and_restored_updates_require_the_same_observed_window() {
        let mut item = loss("1").unwrap();
        for x in [
            None,
            Some(-1.0),
            Some(f32::NAN),
            Some(f32::INFINITY),
            Some(f32::NEG_INFINITY),
        ] {
            item.loss = x;
            assert!(!valid(&item, 400));
        }
        item.loss = Some(1.0);
        item.end_tick = 600;
        assert!(!valid(&item, 400));
        assert!(!valid(&item, 600));
        item.counts = [1846, 36, 402, 6, 99, 382976];
        assert!(valid(&item, 600));
        item.rows -= 1;
        assert!(!valid(&item, 600));
    }
}
