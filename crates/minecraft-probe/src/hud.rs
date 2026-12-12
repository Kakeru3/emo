//! Fixed non-attributing HUD reference policy for one normal-player pilot.
pub mod arm;
pub mod continuous_case;
use eyre::{Result, ensure, eyre};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use value_formation::choice::{Candidate, ContextSignals, choose, pressure};

pub const ACTOR: &str = "HudResident";
pub const PROFILE: &str = include_str!("../fixture/hud-choice-v1.json");
pub const OP: &str = "act.1.meal";
pub fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Stack {
    pub slot: u8,
    pub kind: Option<String>,
    pub count: i32,
    pub vanilla_patch: bool,
    pub packet: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Hud {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<Value>,
    pub session: String,
    pub actor: String,
    pub world: Option<String>,
    pub entity: Option<i32>,
    pub login: Option<u64>,
    pub generation: u64,
    pub normal: bool,
    pub known_death: bool,
    pub survival: bool,
    pub stamp_ms: u64,
    pub watermark: u64,
    pub hp: Option<(u64, f32)>,
    pub hud: Option<(u64, f32, u32, f32)>,
    pub food_changed: Option<u64>,
    pub sky: Option<bool>,
    pub reach: Option<[f64; 2]>,
    pub inventory: Option<u64>,
    pub own_menu: bool,
    pub main: Option<Stack>,
    pub offhand: Option<Stack>,
    pub hands_match_ecs: bool,
    pub ordinary_use_signals: Vec<(u64, String)>,
}
impl Hud {
    pub fn food(&self) -> Option<u32> {
        let (packet, hp, food, saturation) = self.hud?;
        let login = self.login?;
        let change = self.food_changed?;
        (self.actor == ACTOR
            && !self.session.is_empty()
            && self.entity.is_some()
            && self.world.as_deref() == Some("minecraft:overworld")
            && login <= change
            && change <= packet
            && packet <= self.watermark
            && self.generation == 1
            && self.normal
            && !self.known_death
            && hp.is_finite()
            && hp > 0.
            && food <= 20
            && saturation.is_finite()
            && (0.0..=20.).contains(&saturation)
            && self
                .hp
                .is_some_and(|(p, h)| login <= p && p <= self.watermark && h.is_finite() && h > 0.))
        .then_some(food)
    }
    pub fn eligibility(&self) -> &'static str {
        if self.known_death
            || self.hp.is_some_and(|(_, h)| h == 0.)
            || self.hud.is_some_and(|(_, h, _, _)| h == 0.)
        {
            return "known_dead";
        }
        let Some(food) = self.food() else {
            return "unknown_body";
        };
        if self.reach != Some([4.5, 3.0])
            || !self.survival
            || self.sky != Some(true)
            || !self.own_menu
            || !self.hands_match_ecs
        {
            return "unavailable_hand_or_role";
        }
        let (Some(main), Some(off), Some(inv)) = (&self.main, &self.offhand, self.inventory) else {
            return "unknown_inventory";
        };
        if ![main, off]
            .iter()
            .all(|s| inv <= s.packet && s.packet <= self.watermark)
            || !self.login.is_some_and(|p| p <= inv)
            || !(36..45).contains(&main.slot)
            || main.kind.as_deref() != Some("minecraft:apple")
            || main.count <= 0
            || main.count > 64
            || !main.vanilla_patch
            || off.slot != 45
            || off.count != 0
            || off.kind.is_some()
            || !off.vanilla_patch
        {
            return "ineligible_hand";
        }
        if food == 20 { "full" } else { "eligible" }
    }
    /// The current carrier must be new even if the absolute value is unchanged.
    /// A different value requires a post-enqueue change in this same downlink.
    pub fn fresh_after(&self, at_enqueue: &Self) -> bool {
        self.same_body(at_enqueue)
            && self.food().is_some()
            && self
                .hud
                .is_some_and(|(p, _, _, _)| p > at_enqueue.watermark)
            && (self.food() == at_enqueue.food()
                || self.food_changed.is_some_and(|p| p > at_enqueue.watermark))
    }
    pub fn same_body(&self, other: &Self) -> bool {
        self.session == other.session
            && self.actor == other.actor
            && self.entity == other.entity
            && self.login == other.login
            && self.world == other.world
            && self.generation == other.generation
    }
}
#[derive(Deserialize)]
struct Profile {
    previous_weights: [f32; 8],
    meal: [f64; 8],
    rest: [f64; 8],
    observe: [f64; 8],
    uncertainty: f64,
    interruption: f64,
    next_incumbent: String,
    nutrition_control_pairs: Vec<[u32; 2]>,
}
fn rank(
    profile: &Profile,
    food: Option<u32>,
    meal: bool,
    outstanding: bool,
    available: bool,
) -> Result<Value> {
    ensure!(food.is_none_or(|f| f <= 20), "nutrition outside HUD range");
    let n = food.map(|f| f64::from(f) / 20.);
    let p = pressure(
        &ContextSignals {
            nutrition_fraction: n,
            ..Default::default()
        },
        None,
    )
    .map_err(|e| eyre!(e))?;
    let candidates = [
        ("meal", profile.meal, meal && !outstanding),
        ("rest", profile.rest, available),
        ("observe", profile.observe, available),
    ]
    .map(|(id, q, feasible)| Candidate {
        id: id.into(),
        q,
        feasible,
        permitted: true,
        emergency_allowed: true,
        interruption_cost: profile.interruption,
        predicted_uncertainty: profile.uncertainty,
    });
    let choice = choose(
        profile.previous_weights,
        p,
        &candidates,
        outstanding.then_some(profile.next_incumbent.as_str()),
    )
    .map_err(|e| eyre!(e))?;
    Ok(
        json!({"nutrition":n,"nutrition_deficit_term":n.map(|v|0.6*((0.8-v)/0.8).max(0.).powi(2)), "fatigue":null,
        "history_incumbent":outstanding.then_some(profile.next_incumbent.as_str()),"reserved_meal":outstanding,"choice":choice,"executed":false}),
    )
}
pub fn decision(h: &Hud, unresolved: bool) -> Result<Value> {
    rank(
        &serde_json::from_str(PROFILE)?,
        h.food(),
        h.eligibility() == "eligible",
        unresolved,
        h.food().is_some() && h.survival,
    )
}
pub fn comparisons(h: &Hud, original: Option<u32>) -> Result<Value> {
    ensure!(h.food().is_some() && h.survival, "missing comparison body");
    let p: Profile = serde_json::from_str(PROFILE)?;
    let observed_pair = original.zip(h.food()).map(|(l, r)| [l, r]);
    let rows=p.nutrition_control_pairs.iter().chain(observed_pair.iter()).map(|pair| ->Result<_>{
        let [left,right]=*pair;
        Ok(json!({"food_override":pair,"left":rank(&p,Some(left),false,true,true)?,"right":rank(&p,Some(right),false,true,true)?}))
    }).collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"kind":"controlled_replay","fixed_hud_sha256":hash(&serde_json::to_vec(&json!(h))?),"profile_sha256":hash(PROFILE.as_bytes()),"only_override":"nutrition_points","observed_pair":observed_pair,"pairs":rows}),
    )
}
pub fn credits() -> Value {
    json!({"action_conditioned_targets":0,"c055_count":0,"c057_eligible_axes":([false;8]),"c057_count":0,"new_credit":0})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn observed() -> Hud {
        Hud {
            actor: ACTOR.into(),
            session: "owned.session".into(),
            transfer: None,
            world: Some("minecraft:overworld".into()),
            entity: Some(1),
            login: Some(1),
            generation: 1,
            normal: true,
            known_death: false,
            survival: true,
            hp: Some((5, 20.)),
            hud: Some((5, 20., 6, 0.)),
            food_changed: Some(5),
            watermark: 8,
            stamp_ms: 20,
            sky: Some(true),
            reach: Some([4.5, 3.]),
            inventory: Some(2),
            own_menu: true,
            main: Some(Stack {
                slot: 36,
                kind: Some("minecraft:apple".into()),
                count: 1,
                vanilla_patch: true,
                packet: 2,
            }),
            offhand: Some(Stack {
                slot: 45,
                kind: None,
                count: 0,
                vanilla_patch: true,
                packet: 2,
            }),
            hands_match_ecs: true,
            ordinary_use_signals: vec![],
        }
    }
    #[test]
    fn ordinary_authority_requires_positive_living_owner_and_known_both_hands() {
        let h = observed();
        assert_eq!(h.eligibility(), "eligible");
        let mut full = h.clone();
        full.hud.as_mut().unwrap().2 = 20;
        assert_eq!(full.eligibility(), "full");
        let mut dead = h.clone();
        dead.known_death = true;
        assert_eq!(dead.eligibility(), "known_dead");
        let mut hp = h.clone();
        hp.hp = Some((6, 0.));
        assert_eq!(hp.eligibility(), "known_dead");
        let mut missing = h.clone();
        missing.hp = None;
        assert_eq!(missing.eligibility(), "unknown_body");
        let mut unavailable = h.clone();
        unavailable.main = None;
        assert_eq!(unavailable.eligibility(), "unknown_inventory");
        for i in 0..9 {
            let mut other = h.clone();
            match i {
                0 => other.main.as_mut().unwrap().vanilla_patch = false,
                1 => other.main.as_mut().unwrap().slot = 9,
                2 => other.offhand.as_mut().unwrap().count = 1,
                3 => other.own_menu = false,
                4 => other.survival = false,
                5 => other.sky = Some(false),
                6 => other.hands_match_ecs = false,
                7 => other.generation = 2,
                _ => other.main.as_mut().unwrap().count = -1,
            }
            assert_ne!(other.eligibility(), "eligible");
        }
    }
    #[test]
    fn nutrition_requires_a_new_carrier_and_consistent_change_in_the_same_login() {
        let at = observed();
        let mut after = at.clone();
        after.watermark += 4;
        assert!(!after.fresh_after(&at));
        after.hud.as_mut().unwrap().0 = at.watermark + 1;
        assert!(after.fresh_after(&at));
        after.hud.as_mut().unwrap().2 = 10;
        assert!(!after.fresh_after(&at));
        after.food_changed = Some(at.watermark);
        assert!(!after.fresh_after(&at));
        after.food_changed = Some(at.watermark + 1);
        assert!(after.fresh_after(&at));
        after.session = "another.login".into();
        assert!(!after.fresh_after(&at));
        assert_eq!(after.food(), Some(10));
    }
    #[test]
    fn unchanged_and_discriminating_pairs_keep_the_same_pending_hand_without_credit() {
        let h = observed();
        assert_eq!(decision(&h, false).unwrap()["choice"]["selected"], "meal");
        let controlled = comparisons(&h, Some(6)).unwrap();
        let rows = controlled["pairs"].as_array().unwrap();
        for (record, pair) in rows.iter().zip([
            ["rest", "observe"],
            ["rest", "rest"],
            ["observe", "observe"],
            ["rest", "rest"],
        ]) {
            for (side, name) in ["left", "right"].into_iter().zip(pair) {
                assert_eq!(record[side]["choice"]["selected"], name);
                assert!(
                    record[side]["choice"]["ranking"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["id"] == "meal" && r["admissible"] == false)
                );
                assert!(
                    record[side]["choice"]["pressure"]["missing_terms"][0]
                        .as_array()
                        .unwrap()
                        .contains(&json!("fatigue"))
                );
            }
        }
        let mut h = h;
        h.hp = None;
        let d = decision(&h, true).unwrap();
        assert!(d["choice"]["selected"].is_null());
        assert!(d["nutrition_deficit_term"].is_null());
        assert_eq!(
            credits()["c057_eligible_axes"],
            json!([false, false, false, false, false, false, false, false])
        );
    }
}
