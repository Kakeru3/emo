//! Registered ordinary authority in the continuing-decision study.
use super::*;
pub const PLAN: &str = include_str!("../../../training-model/profiles/continuous-decision-v1.md");
pub const RUNTIME: &str = include_str!("../../fixture/continuous-decision-pools-v1.md");
pub const RUNTIME_SHA: &str = "dd1b0f5b5f1c883168458ffcf95e0e9e4feb3d5143a945a754a0c1d0def897b4";
pub fn runtime() -> Value {
    json!({"profile":"azalea.bevy-pools.v1","sha256":RUNTIME_SHA,"text":RUNTIME,"io":1,"async_compute":1,"compute":1})
}
pub fn runtime_witness(v: &Value) -> bool {
    v["profile"] == "azalea.bevy-pools.v1"
        && v["registration"] == RUNTIME_SHA
        && v["io"] == 1
        && v["async_compute"] == 1
        && v["compute"] == 1
        && v["available_cpus"].as_u64().is_some_and(|n| n >= 1)
}
pub const REG: &str = "7e6be7d3bc6cc1e5d402b3ec0aee3f16adf6a977ec6f4411c9cd4134026258b0";
pub fn arm(scope: &str) -> Result<&'static str> {
    let body = scope
        .strip_prefix("decision-")
        .ok_or_else(|| eyre!("different research scope"))?;
    let (series, arm) = body
        .split_once('-')
        .ok_or_else(|| eyre!("missing decision case"))?;
    ensure!(
        !series.is_empty() && series.bytes().all(|c| c.is_ascii_digit()),
        "wrong cohort"
    );
    match arm {
        "hungry" => Ok("hungry"),
        "full" => Ok("full"),
        _ => Err(eyre!("unregistered case")),
    }
}
pub fn origin(h: &Hud, scope: &str) -> bool {
    h.transfer.as_ref().is_some_and(|t| {
        t["scope"] == scope
            && t["writer_epoch"] == 1
            && t["login_profile_name"] == ACTOR
            && t["login_profile_uuid"] == t["entity_uuid"]
            && t["entity_uuid"]
                .as_str()
                .is_some_and(|s| s.len() == 36 && !s.starts_with("00000000-"))
            && t["host_boot"].as_str().is_some_and(|v| v.len() == 36)
            && t["world_incarnation"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && t["login_received_ms"]
                .as_u64()
                .zip(t["carrier_received_ms"].as_u64())
                .is_some_and(|(a, b)| a <= b && b <= h.stamp_ms)
    })
}
pub fn intent(h: &Hud, scope: &str) -> Result<Value> {
    ensure!(
        arm(scope)? == "hungry" && origin(h, scope) && h.eligibility() == "eligible",
        "ordinary physical use unavailable"
    );
    Ok(
        json!({"format":"decision.use.v1","id":"meal.605","actor":ACTOR,"scope":scope,"writer_epoch":1,"tick":605,"session":h.session,"from":"hud.605",
    "generation":h.generation,"origin_sha256":hash(&serde_json::to_vec(&json!(h))?),"expiry_ms":h.stamp_ms.checked_add(4000).ok_or_else(||eyre!("deadline overflow"))?}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_study_or_server_control_cannot_claim_a_meal() {
        assert_eq!(arm("decision-617-full").unwrap(), "full");
        assert_eq!(arm("decision-617-hungry").unwrap(), "hungry");
        for bad in [
            "continuous-hud-617",
            "hudmeal-transfer-617-hungry-one",
            "decision--hungry",
            "decision-59-full-hungry",
            "decision-foo-hungry",
        ] {
            assert!(arm(bad).is_err());
        }
        assert!(super::super::arm::Arm::scope("decision-617-hungry").is_none());
    }
}
