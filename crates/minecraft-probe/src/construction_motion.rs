//! Conditions for an uninterrupted stationary construction view on one monitored ordinary connection.
use serde_json::Value;
pub fn covered(j: &Value, watermark: &Value, entity: &Value) -> bool {
    let login = &j["login"][0];
    j["profile"] == "protocol777.motion.v3"
        && j["connection_errors"].as_u64() == Some(0)
        && watermark
            .as_u64()
            .is_some_and(|w| w > 0 && j["through_seq"].as_u64() == Some(w))
        && j["gaps"].as_array().is_some_and(Vec::is_empty)
        && j["login"].as_array().is_some_and(|a| a.len() == 1)
        && j["updates"].as_array().is_some_and(|a| a.len() == 1)
        && entity.as_i64().is_some_and(|id| {
            login["entity"].as_i64() == Some(id)
                && j["updates"][0]["local_entity"].as_i64() == Some(id)
        })
}
pub fn continuous(
    before: &Value,
    after: &Value,
    from: &Value,
    through: &Value,
    entity: &Value,
) -> bool {
    covered(before, from, entity)
        && covered(after, through, entity)
        && through.as_u64() >= from.as_u64()
        && before["login"] == after["login"]
        && before["updates"] == after["updates"]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn an_uninterrupted_origin_requires_every_cursor_and_the_same_owned_body() {
        let initial = json!({"profile":"protocol777.motion.v3","gaps":[],"through_seq":175,"connection_errors":0,"login":[{"seq":1,"entity":25}],"updates":[{"kind":"player_position","local_entity":25,"seq":22}]});
        let mut later = initial.clone();
        later["through_seq"] = json!(193);
        let qualifies = |v: &Value| continuous(&initial, v, &json!(175), &json!(193), &json!(25));
        assert!(qualifies(&later));
        assert!(!qualifies(&initial));
        for (key, val) in [
            ("connection_errors", json!(1)),
            ("connection_errors", Value::Null),
            ("through_seq", json!(192)),
            ("through_seq", Value::Null),
            ("gaps", json!([[177, 180]])),
            ("profile", json!("protocol777.motion.v2")),
        ] {
            let mut bad = later.clone();
            bad[key] = val;
            assert!(!qualifies(&bad));
        }
        let mut changed = later.clone();
        changed["updates"][0]["local_entity"] = json!(14);
        assert!(!qualifies(&changed));
        let mut absent = later.clone();
        absent["login"][0]["entity"] = Value::Null;
        assert!(!qualifies(&absent));
        let mut corrected = later;
        corrected["updates"]
            .as_array_mut()
            .unwrap()
            .push(json!({"kind":"own_entity_motion","seq":192,"local_entity":25}));
        assert!(!qualifies(&corrected));
    }
}
