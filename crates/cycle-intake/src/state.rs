use crate::{
    Result,
    input::{Change, Event, LIMIT, PROFILE, Registration},
};
use emo_contracts::sha256;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Appearance {
    pub event: String,
    pub source: String,
    pub source_ms: u64,
    pub world_ms: u64,
    pub game_tick: u64,
    pub material: String,
    pub previous_report_disagreed: bool,
    pub linked_observations: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Impact {
    pub event: String,
    pub source: String,
    pub source_ms: u64,
    pub world_ms: u64,
    pub game_tick: u64,
    pub health_change_fraction: f64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub profile: String,
    pub registration_sha256: String,
    pub agent: String,
    pub branch: String,
    pub revision: i64,
    pub cycle: i64,
    pub logical_ms: u64,
    pub parent_frame_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration: Option<Registration>,
    pub observations: Vec<Event>,
    pub known_blocks: BTreeMap<String, Appearance>,
    pub latest_own_damage: Option<Impact>,
}
pub fn genesis(r: &Registration) -> Result<State> {
    Ok(State {
        profile: PROFILE.into(),
        registration_sha256: sha256(&serde_json::to_vec(r)?),
        agent: r.agent.clone(),
        branch: r.branch.clone(),
        revision: 1,
        cycle: 0,
        logical_ms: 0,
        parent_frame_sha256: None,
        registration: Some(r.clone()),
        observations: vec![],
        known_blocks: BTreeMap::new(),
        latest_own_damage: None,
    })
}
pub fn cycle_ms(cycle: i64) -> Result<u64> {
    if cycle < 1 {
        return Err("invalid logical cycle".into());
    }
    crate::input::step_ms(cycle as u64)
}
pub fn select(mut eligible: Vec<Event>) -> Vec<Event> {
    eligible.sort_unstable_by(|a, b| {
        b.urgent()
            .cmp(&a.urgent())
            .then(a.source_ms.cmp(&b.source_ms))
            .then(a.id.cmp(&b.id))
    });
    eligible.truncate(LIMIT);
    eligible
}
pub fn apply(previous: &State, cycle: i64, ordered: Vec<Event>) -> Result<State> {
    if cycle != previous.cycle + 1 {
        return Err("nonconsecutive cycle".into());
    }
    let mut next = previous.clone();
    next.parent_frame_sha256 = Some(sha256(&serde_json::to_vec(previous)?));
    next.registration = None;
    next.cycle = cycle;
    next.revision += 1;
    next.logical_ms = cycle_ms(cycle)?;
    for e in &ordered {
        let stamp = (e.game_tick, e.world_ms, e.source_ms, &e.id);
        match &e.change {
            Change::Block {
                dimension,
                x,
                y,
                z,
                before,
                after,
            } => {
                let cell = format!("{dimension}/{x}/{y}/{z}");
                let previous = next.known_blocks.get(&cell);
                if previous
                    .is_some_and(|p| (p.game_tick, p.world_ms, p.source_ms, &p.event) > stamp)
                {
                    continue;
                }
                let conflict = previous
                    .zip(before.as_ref())
                    .is_some_and(|(p, prior)| prior != &p.material);
                let linked_observations = match previous.zip(before.as_ref()) {
                    Some((p, before)) if *before == p.material => p
                        .linked_observations
                        .checked_add(1)
                        .ok_or("block observation counter exhausted")?,
                    _ => 1,
                };
                next.known_blocks.insert(
                    cell,
                    Appearance {
                        event: e.id.clone(),
                        source: e.source.clone(),
                        source_ms: e.source_ms,
                        world_ms: e.world_ms,
                        game_tick: e.game_tick,
                        material: after.clone(),
                        previous_report_disagreed: conflict,
                        linked_observations,
                    },
                );
            }
            Change::Damage {
                health_change_fraction,
            } => {
                if next
                    .latest_own_damage
                    .as_ref()
                    .is_some_and(|p| (p.game_tick, p.world_ms, p.source_ms, &p.event) > stamp)
                {
                    continue;
                }
                next.latest_own_damage = Some(Impact {
                    event: e.id.clone(),
                    source: e.source.clone(),
                    source_ms: e.source_ms,
                    world_ms: e.world_ms,
                    game_tick: e.game_tick,
                    health_change_fraction: *health_change_fraction,
                });
            }
        }
    }
    next.observations = ordered;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Producer;
    fn base() -> State {
        let r = Registration {
            profile: PROFILE.into(),
            agent: "resident".into(),
            branch: "life".into(),
            run: "trial".into(),
            world: "world".into(),
            world_epoch: 1,
            world_boot: "boot".into(),
            perception_policy_digest: sha256(b"policy"),
            streams: [(
                "eye".into(),
                Producer {
                    boot: "eye.1".into(),
                    ed25519_public_key: "00".repeat(32),
                },
            )]
            .into(),
        };
        genesis(&r).unwrap()
    }
    fn block(id: &str, time: u64, before: &str, after: &str) -> Event {
        Event {
            id: id.into(),
            source: "eye".into(),
            sequence: time as i64,
            source_ms: 0,
            game_tick: time,
            world_ms: time * 50,
            evidence_ids: vec![],
            verified_evidence_sha256: Default::default(),
            change: Change::Block {
                dimension: "lab".into(),
                x: 0,
                y: 64,
                z: 0,
                before: Some(before.into()),
                after: after.into(),
            },
            signed_sha256: sha256(id.as_bytes()),
        }
    }
    #[test]
    fn source_order_changes_the_length_of_the_observed_material_chain() {
        let old = block("a", 10, "stone", "air");
        let new = block("b", 11, "air", "glass");
        let ordered = apply(&base(), 1, select(vec![new.clone(), old.clone()])).unwrap();
        let arrival_only = apply(&base(), 1, vec![new, old]).unwrap();
        assert_eq!(ordered.known_blocks["lab/0/64/0"].linked_observations, 2);
        assert_eq!(
            arrival_only.known_blocks["lab/0/64/0"].linked_observations,
            1
        );
        assert_eq!(ordered.known_blocks["lab/0/64/0"].material, "glass");
    }
    #[test]
    fn inconsistent_or_unobserved_predecessor_starts_another_chain() {
        let mut unknown = block("c", 30, "unused", "wood");
        if let Change::Block { before, .. } = &mut unknown.change {
            *before = None
        }
        let first = apply(
            &base(),
            1,
            vec![
                block("a", 10, "ice", "air"),
                block("b", 20, "grass", "glass"),
            ],
        )
        .unwrap();
        let cell = &first.known_blocks["lab/0/64/0"];
        assert!(cell.previous_report_disagreed);
        assert_eq!(cell.linked_observations, 1);
        let next = apply(&first, 2, vec![unknown]).unwrap();
        assert_eq!(next.known_blocks["lab/0/64/0"].linked_observations, 1);
        assert!(!next.known_blocks["lab/0/64/0"].previous_report_disagreed);
        assert_eq!(
            next.parent_frame_sha256,
            Some(sha256(&serde_json::to_vec(&first).unwrap()))
        );
    }
    #[test]
    fn logical_time_has_safe_bounds_and_never_skips_a_cycle() {
        assert_eq!(cycle_ms(1).unwrap(), 100);
        assert_eq!(cycle_ms(90071992547409).unwrap(), 9007199254740900);
        for n in [-1, 0, 90071992547410, i64::MAX] {
            assert!(cycle_ms(n).is_err())
        }
        assert!(apply(&base(), 2, vec![]).is_err());
    }
}
