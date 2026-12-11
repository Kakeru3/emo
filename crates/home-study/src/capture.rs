//! Verify recorded bench physics without requiring a fixture's names, seeded layout,
//! serialization, or pseudorandom choice of shifts.
use crate::{
    Result, digest, require,
    world::{self, Event, Names, Present, TICK, World},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub struct HistoryCapture {
    pub raw_sha256: String,
    pub world: World,
    typed_sha256: String,
    shifts: usize,
    deliveries: usize,
}

fn replay_events(end: &Present, observed: &[Event], shared: bool) -> Result<(World, usize, usize)> {
    let first = observed.first().ok_or("empty recorded history")?;
    end.matches_last(observed.last().ok_or("empty recorded history")?)?;
    require(
        end.benches.iter().collect::<BTreeSet<_>>().len() == 3,
        "bench locations must be physically distinct",
    )?;
    let origin = first
        .at
        .checked_sub(TICK)
        .ok_or("missing first bench tick")?;
    let elapsed = u64::try_from(observed.len())?
        .checked_mul(TICK)
        .ok_or("bench history duration overflow")?;
    require(
        origin.checked_add(elapsed) == Some(end.time),
        "recorded duration differs from native clock",
    )?;
    let meals = u16::try_from(observed.iter().filter(|e| e.verb == "eat").count())?;
    let mut start = end.clone();
    start.time = origin;
    start.position = first.position;
    start.peer_position = first.peer_position;
    start.peer = first.peer.clone();
    start.wood = first.wood_before;
    start.delivered = first.delivered_before;
    start.peer_wood = first.peer_wood;
    start.peer_delivered = first.peer_delivered;
    start.nutrition = first.nutrition;
    start.fatigue = first.fatigue;
    start.meals = end.meals.checked_add(meals).ok_or("meal stock overflow")?;
    require(start.nutrition <= 100, "impossible initial nutrition")?;
    // Display names and replacement identity have no role in an original-identity capture.
    let names = Names {
        peer: start.peer.clone(),
        sites: start.sites.clone(),
        display: Default::default(),
        replacement: String::new(),
    };
    let mut w = World {
        state: start,
        names,
        log: Vec::with_capacity(observed.len()),
    };
    let mut shifts = 0;
    let mut recurring = 0;
    let mut deliveries = 0;
    while let Some(e) = observed
        .get(w.log.len())
        .filter(|e| e.verb == "peer_fits_panel")
    {
        let slot = |id: &str| {
            end.sites
                .iter()
                .position(|s| s == id)
                .ok_or("work uses unknown bench")
        };
        let own = slot(&e.worker_site)?;
        let peer = slot(&e.peer_site)?;
        require(
            !(own == 2 && peer == 2),
            "prospective joint job already present in history",
        )?;
        require(
            (own == peer) == shared,
            "observed work does not implement the registered history condition",
        )?;
        w.work(own, peer, e.open)?;
        recurring += usize::from(peer == 0);
        deliveries += usize::from(e.open);
        shifts += 1;
    }
    require(
        recurring >= 2 && deliveries > 0,
        "missing recurring work or observed delivery",
    )?;
    let mut breaks = BTreeSet::new();
    while let Some(e) = observed.get(w.log.len()) {
        if e.verb == "observe_present_worker" {
            require(
                w.log.len() + 1 == observed.len() && w.state.position == end.benches[2],
                "present observation outside final meeting",
            )?;
            w.greet(false);
        } else {
            w.break_action(&e.verb)?;
            breaks.insert(e.verb.as_str());
        }
    }
    require(
        ["walk_to_break", "eat", "rest", "walk_to_meeting"]
            .iter()
            .all(|v| breaks.contains(v))
            && observed
                .last()
                .is_some_and(|e| e.verb == "observe_present_worker")
            && &w.state == end
            && w.log.len() == observed.len(),
        "history does not restore the presented bench scene",
    )?;
    Ok((w, shifts, deliveries))
}

impl HistoryCapture {
    pub fn read(bytes: &[u8], raw_sha256: String, end: &Present, shared: bool) -> Result<Self> {
        let observed: Vec<Event> = serde_json::from_slice(bytes)?;
        let (mut replay, shifts, deliveries) = replay_events(end, &observed, shared)?;
        let mut names = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for (expected, actual) in replay.log.iter_mut().zip(&observed) {
            require(
                !actual.id.trim().is_empty() && seen.insert(&actual.id),
                "duplicate or empty native event identity",
            )?;
            let causal: BTreeSet<_> = expected
                .causes
                .iter()
                .map(|id| names.get(id).copied().ok_or("unresolved prior fitting"))
                .collect::<std::result::Result<_, _>>()?;
            require(
                actual.causes.len() == causal.len()
                    && actual.causes.iter().collect::<BTreeSet<_>>() == causal,
                "causes differ from actual contributing fittings",
            )?;
            names.insert(expected.id.clone(), &actual.id);
            expected.id.clone_from(&actual.id);
            expected.causes.clone_from(&actual.causes);
            require(
                expected == actual,
                "native event differs from observed physical transition",
            )?;
        }
        // Keep the supplied typed trajectory, including its actual IDs and causal ordering.
        let typed_sha256 = digest(&serde_json::to_vec(&observed)?);
        replay.log = observed;
        Ok(Self {
            raw_sha256,
            world: replay,
            typed_sha256,
            shifts,
            deliveries,
        })
    }
    pub fn pair(&self, other: &Self, id: u64) -> Result<Value> {
        require(
            self.raw_sha256 != other.raw_sha256 && self.world.log != other.world.log,
            "both histories are the same trajectory",
        )?;
        world::matched_exposure(&self.world, &other.world)?;
        require(
            self.world.log.iter().zip(&other.world.log).all(|(a, b)| {
                a.peer == b.peer
                    && a.peer_bench == b.peer_bench
                    && a.peer_site == b.peer_site
                    && a.wood_before == b.wood_before
                    && a.delivered_before == b.delivered_before
            }),
            "paired peer work schedule or starting stock differs",
        )?;
        Ok(
            json!({"world":id,"shared_raw_sha256":self.raw_sha256,"parallel_raw_sha256":other.raw_sha256,
            "shared_typed_sha256":self.typed_sha256,"parallel_typed_sha256":other.typed_sha256,
            "work_shifts_per_history":self.shifts,"successful_deliveries_per_history":self.deliveries}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // A second recorder has its own clock, layout, stock, names and five shifts.
    // Only the physical roles and matched work exposure are fixed by the registration.
    #[test]
    fn five_shift_independent_capture_and_collocated_benches() -> Result<()> {
        let mut captures = Vec::new();
        for shared in [true, false] {
            let mut w = World::new(
                7,
                Names {
                    peer: "Arden".into(),
                    sites: ["roof", "tools", "meeting"].map(str::to_owned),
                    display: Default::default(),
                    replacement: String::new(),
                },
            );
            w.state.time = 3_600_000;
            w.state.benches = [944, 946, 945];
            w.state.position = 945;
            w.state.peer_position = 945;
            w.state.wood = 37;
            w.state.delivered = 2;
            w.state.peer_wood = 28;
            w.state.peer_delivered = 4;
            for (other, open) in [(0, true), (0, false), (1, true), (0, true), (1, true)] {
                w.work(if shared { other } else { 1 - other }, other, open)?;
            }
            for verb in ["walk_to_break", "rest", "eat", "walk_to_meeting"] {
                w.break_action(verb)?;
            }
            w.greet(false);
            let b = serde_json::to_vec(&w.log)?;
            captures.push(HistoryCapture::read(&b, digest(&b), &w.state, shared)?);
            w.state.benches[0] = w.state.benches[1];
            assert!(
                matches!(HistoryCapture::read(&b,digest(&b),&w.state,shared),Err(e) if e.to_string().contains("physically distinct"))
            );
        }
        let pair = captures[0].pair(&captures[1], 42)?;
        assert_eq!(pair["work_shifts_per_history"], 5);
        assert_eq!(pair["successful_deliveries_per_history"], 4);
        Ok(())
    }
}
