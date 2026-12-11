//! Registered prospective arms and their requirements on an ordinary player's origin.
use super::{ACTOR, Hud};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Arm {
    Full,
    HungryOne,
    HungryTwo,
}
impl Arm {
    pub fn scope(branch: &str) -> Option<Self> {
        let study = branch.strip_prefix("hudmeal-transfer-")?;
        [
            ("-full", Self::Full),
            ("-hungry-one", Self::HungryOne),
            ("-hungry-two", Self::HungryTwo),
        ]
        .into_iter()
        .find_map(|(suffix, arm)| {
            study
                .strip_suffix(suffix)
                .filter(|s| !s.is_empty())
                .map(|_| arm)
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::HungryOne => "hungry-one",
            Self::HungryTwo => "hungry-two",
        }
    }
    pub fn permits_use(self) -> bool {
        self != Self::Full
    }
    pub fn origin_failure(self, pre: &Hud, scope: &str, epoch: i64) -> Option<&'static str> {
        let Some(t) = &pre.transfer else {
            return Some("origin_identity_unavailable");
        };
        if Self::scope(scope) != Some(self)
            || t["scope"] != scope
            || t["writer_epoch"] != epoch
            || t["login_profile_name"] != ACTOR
            || !t["login_profile_uuid"]
                .as_str()
                .is_some_and(|s| s.len() == 36 && !s.starts_with("00000000-"))
            || t["entity_uuid"] != t["login_profile_uuid"]
            || !t["host_boot"].as_str().is_some_and(|s| s.len() == 36)
            || !t["world_incarnation"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        {
            return Some("origin_identity_mismatch");
        }
        if !t["login_received_ms"]
            .as_u64()
            .zip(t["carrier_received_ms"].as_u64())
            .is_some_and(|(login, carrier)| login <= carrier && carrier <= pre.stamp_ms)
        {
            return Some("origin_carrier_unwitnessed");
        }
        let Some(food) = pre.food().filter(|_| pre.survival) else {
            return Some("origin_living_hud_unavailable");
        };
        match self {
            Self::Full if food != 20 => Some("full_origin_not_full"),
            Self::Full => None,
            _ if food == 20 => Some("hungry_origin_not_hungry"),
            _ if pre.eligibility() != "eligible" => Some("hungry_origin_ordinary_use_unavailable"),
            _ => None,
        }
    }
}
