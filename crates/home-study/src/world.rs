//! Small deterministic two-worker bench simulator. Names have no physical effect.
use crate::{Result, require};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const ROUNDS: usize = 26;
pub const TICK: u64 = 10_000;
pub fn draw(mut n: u64) -> u64 {
    n = n.wrapping_add(0x9e3779b97f4a7c15);
    n = (n ^ (n >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    n = (n ^ (n >> 27)).wrapping_mul(0x94d049bb133111eb);
    n ^ (n >> 31)
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Names {
    pub peer: String,
    pub replacement: String,
    pub sites: [String; 3],
    pub display: [String; 5],
}
impl Names {
    pub fn new(seed: u64, rename: bool) -> Self {
        let n = |i| {
            format!(
                "id-{:016x}",
                draw(seed ^ i ^ if rename { u64::MAX } else { 0 })
            )
        };
        Self {
            peer: n(0),
            replacement: n(1),
            sites: [n(2), n(3), n(4)],
            display: std::array::from_fn(|i| format!("worker-or-bench-{}", n(10 + i as u64))),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Present {
    pub time: u64,
    pub position: i32,
    pub peer_position: i32,
    pub benches: [i32; 3],
    pub wood: u16,
    pub delivered: u16,
    pub peer_wood: u16,
    pub peer_delivered: u16,
    pub nutrition: u16,
    pub fatigue: u16,
    pub meals: u16,
    pub peer: String,
    pub sites: [String; 3],
    pub request_site: String,
    pub open: [bool; 3],
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    pub at: u64,
    pub verb: String,
    pub focus: String,
    pub peer: String,
    pub position: i32,
    pub peer_position: i32,
    pub bench_position: i32,
    pub peer_bench: i32,
    pub worker_site: String,
    pub peer_site: String,
    pub open: bool,
    pub peer_wood: u16,
    pub peer_delivered: u16,
    pub wood_before: u16,
    pub wood_after: u16,
    pub delivered_before: u16,
    pub delivered_after: u16,
    pub nutrition: u16,
    pub fatigue: u16,
    pub causes: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct World {
    pub names: Names,
    pub state: Present,
    pub log: Vec<Event>,
}
impl World {
    pub fn new(seed: u64, names: Names) -> Self {
        let origin = (draw(seed) % 101) as i32 - 50;
        let direction = if draw(seed.wrapping_add(1)).is_multiple_of(2) {
            1
        } else {
            -1
        };
        let benches = [origin - direction, origin + direction, origin];
        Self {
            state: Present {
                time: 0,
                position: origin,
                peer_position: origin,
                benches,
                wood: 50,
                delivered: 0,
                peer_wood: 50,
                peer_delivered: 0,
                nutrition: 100,
                fatigue: 0,
                meals: 1,
                sites: names.sites.clone(),
                request_site: names.sites[2].clone(),
                peer: names.peer.clone(),
                open: [true; 3],
            },
            names,
            log: vec![],
        }
    }
    fn event(
        &mut self,
        verb: &str,
        site: usize,
        other: usize,
        open: bool,
        before: [u16; 2],
        causes: Vec<String>,
    ) -> String {
        self.state.time += TICK;
        let s = &self.state;
        let id = format!("local-{}", self.log.len());
        self.log.push(Event {
            id: id.clone(),
            at: s.time,
            verb: verb.to_owned(),
            focus: s.sites[site].clone(),
            peer: s.peer.clone(),
            position: s.position,
            peer_position: s.peer_position,
            bench_position: s.benches[site],
            peer_bench: s.benches[other],
            worker_site: s.sites[site].clone(),
            peer_site: s.sites[other].clone(),
            open,
            peer_wood: s.peer_wood,
            peer_delivered: s.peer_delivered,
            wood_before: before[0],
            wood_after: s.wood,
            delivered_before: before[1],
            delivered_after: s.delivered,
            nutrition: s.nutrition,
            fatigue: s.fatigue,
            causes,
        });
        id
    }
    fn stock(&self) -> [u16; 2] {
        [self.state.wood, self.state.delivered]
    }
    pub fn work(&mut self, site: usize, other: usize, open: bool) -> Result<Event> {
        require(site < 3 && other < 3, "unknown bench")?;
        require(
            self.state.position.abs_diff(self.state.benches[site]) <= 1
                && self.state.peer_position.abs_diff(self.state.benches[other]) <= 1
                && self.state.position.abs_diff(self.state.peer_position) <= 2,
            "outside local reach or observation",
        )?;
        require(
            self.state.wood > 0
                && self.state.peer_wood > 0
                && self.state.open[other]
                && self.state.nutrition > 1
                && self.state.open[site],
            "job unavailable",
        )?;
        let before = self.stock();
        require(
            self.state.time.checked_add(3 * TICK).is_some()
                && self.state.fatigue < u16::MAX
                && (!open
                    || (self.state.delivered < u16::MAX && self.state.peer_delivered < u16::MAX)),
            "bench action exceeds native clock or counter range",
        )?;
        let peer = self.event("peer_fits_panel", site, other, open, before, vec![]);
        let own = self.event("self_fits_panel", site, other, open, before, vec![]);
        // Each worker fits one panel. If assigned to the same bench, both
        // panels are required to release its two-panel batch. Otherwise each
        // bench releases its own single-panel batch. Each worker takes one.
        let mut inputs = [Vec::new(), Vec::new(), Vec::new()];
        inputs[other].push(peer);
        inputs[site].push(own);
        let needed = if site == other { 2 } else { 1 };
        if open && inputs[site].len() == needed {
            self.state.wood -= 1;
            self.state.delivered += 1;
            self.state.peer_wood -= 1;
            self.state.peer_delivered += 1;
        }
        self.state.nutrition -= 1;
        self.state.fatigue += 1;
        self.event(
            "inspect_delivery",
            site,
            other,
            open,
            before,
            inputs[site].clone(),
        );
        Ok(self.log.last().unwrap().clone())
    }
    pub fn restore_by_actions(&mut self) -> Result<()> {
        require(
            self.state.meals > 0 && self.state.time.checked_add(4 * TICK).is_some(),
            "break unavailable",
        )?;
        for verb in ["walk_to_break", "eat", "rest", "walk_to_meeting"] {
            self.break_action(verb)?;
        }
        Ok(())
    }
    pub fn break_action(&mut self, verb: &str) -> Result<()> {
        require(
            self.state.time.checked_add(TICK).is_some(),
            "bench clock overflow",
        )?;
        match verb {
            "walk_to_break" => self.state.position = self.state.benches[0],
            "eat" => {
                require(
                    self.state.meals > 0 && self.state.position == self.state.benches[0],
                    "meal or break location unavailable",
                )?;
                self.state.meals -= 1;
                self.state.nutrition = self.state.nutrition.saturating_add(30).min(100);
            }
            "rest" => {
                require(
                    self.state.position == self.state.benches[0],
                    "rest outside break location",
                )?;
                self.state.fatigue = self.state.fatigue.saturating_sub(30);
            }
            "walk_to_meeting" => self.state.position = self.state.benches[2],
            _ => return Err("unknown break action".into()),
        }
        self.event(verb, 2, 2, true, self.stock(), vec![]);
        Ok(())
    }
    pub fn greet(&mut self, replacement: bool) {
        if replacement {
            self.state.peer = self.names.replacement.clone();
        }
        self.event("observe_present_worker", 2, 2, true, self.stock(), vec![]);
    }
    pub fn perform(&mut self, choice: usize) -> Result<Event> {
        // Maintenance and other useful work are independent while the third
        // job actually uses a two-person bench with the present worker.
        self.work(choice, 2, true)
    }
    pub fn verify(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        for (i, e) in self.log.iter().enumerate() {
            require(
                e.at == (i as u64 + 1) * TICK && e.id == format!("local-{i}"),
                "discontinuous observation",
            )?;
            require(e.position.abs_diff(e.peer_position) <= 2, "unseen peer")?;
            let site = self
                .state
                .sites
                .iter()
                .position(|id| id == &e.worker_site)
                .ok_or("unknown observed bench")?;
            let other = self
                .state
                .sites
                .iter()
                .position(|id| id == &e.peer_site)
                .ok_or("unknown peer bench")?;
            require(
                e.bench_position == self.state.benches[site]
                    && e.peer_bench == self.state.benches[other],
                "mislabeled bench location",
            )?;
            if i > 0 {
                let previous = &self.log[i - 1];
                require(
                    (previous.wood_after, previous.delivered_after)
                        == (e.wood_before, e.delivered_before),
                    "broken stock continuity",
                )?;
                require(
                    previous.peer == e.peer || e.verb == "observe_present_worker",
                    "unobserved peer replacement",
                )?;
            }
            if e.verb == "inspect_delivery" {
                require(
                    i >= 2
                        && self.log[i - 1].verb == "self_fits_panel"
                        && self.log[i - 2].verb == "peer_fits_panel",
                    "missing work inputs",
                )?;
                for work in &self.log[i - 2..i] {
                    require(
                        work.position.abs_diff(work.bench_position) <= 1
                            && work.peer_position.abs_diff(work.peer_bench) <= 1
                            && work.worker_site == e.worker_site
                            && work.peer_site == e.peer_site
                            && work.peer == e.peer
                            && work.open == e.open,
                        "receipt disagrees with observed fitting inputs",
                    )?;
                }
                let mut causes = vec![self.log[i - 1].id.clone()];
                if e.worker_site == e.peer_site {
                    causes.insert(0, self.log[i - 2].id.clone());
                }
                require(
                    causes == e.causes && e.causes.iter().all(|id| seen.contains(id)),
                    "receipt source mismatch",
                )?;
                require(
                    Some(e.delivered_after) == e.delivered_before.checked_add(u16::from(e.open))
                        && Some(e.wood_before) == e.wood_after.checked_add(u16::from(e.open)),
                    "receipt does not balance",
                )?;
            }
            seen.insert(e.id.clone());
        }
        self.state
            .matches_last(self.log.last().ok_or("missing observed state")?)
    }
}
impl Present {
    pub fn matches_last(&self, last: &Event) -> Result<()> {
        require(
            (
                last.at,
                last.wood_after,
                last.delivered_after,
                last.peer_wood,
                last.peer_delivered,
                last.position,
                last.peer_position,
                last.nutrition,
                last.fatigue,
                &last.peer,
            ) == (
                self.time,
                self.wood,
                self.delivered,
                self.peer_wood,
                self.peer_delivered,
                self.position,
                self.peer_position,
                self.nutrition,
                self.fatigue,
                &self.peer,
            ),
            "current state does not match last observation",
        )?;
        Ok(())
    }
}
pub fn history(seed: u64, shared: bool, rename: bool) -> Result<World> {
    let mut w = World::new(seed, Names::new(seed, rename));
    for i in 0..ROUNDS {
        // Most shifts concern the recurring bench, with occasional shifts at the other bench.
        let shift = draw(seed ^ (i as u64 + 1).wrapping_mul(7919));
        let peer = usize::from(shift.is_multiple_of(7));
        let site = if shared { peer } else { 1 - peer };
        // Each six-shift block includes one closed delivery shutter in both histories.
        let open = i % 6 != (draw(seed.wrapping_add((i / 6) as u64)) % 6) as usize;
        w.work(site, peer, open)?;
    }
    w.restore_by_actions()?;
    w.verify()?;
    Ok(w)
}
pub fn matched_exposure(a: &World, b: &World) -> Result<()> {
    require(
        a.state == b.state && a.log.len() == b.log.len(),
        "unequal present or observation budget",
    )?;
    for (x, y) in a.log.iter().zip(&b.log) {
        require(
            (
                x.peer_wood,
                x.peer_delivered,
                &x.verb,
                x.at,
                x.open,
                x.wood_after,
                x.delivered_after,
                x.nutrition,
                x.fatigue,
                x.position,
                x.peer_position,
            ) == (
                y.peer_wood,
                y.peer_delivered,
                &y.verb,
                y.at,
                y.open,
                y.wood_after,
                y.delivered_after,
                y.nutrition,
                y.fatigue,
                y.position,
                y.peer_position,
            ),
            "unequal history exposure/cost",
        )?;
    }
    Ok(())
}
pub fn matched(a: &World, b: &World) -> Result<()> {
    matched_exposure(a, b)?;
    let mut expected = None;
    for world in [a, b] {
        for c in 0..3 {
            let mut trial = world.clone();
            trial.perform(c)?;
            trial.verify()?;
            let s = trial.state;
            let outcome = (
                s.time,
                s.wood,
                s.peer_wood,
                s.peer_delivered,
                s.delivered,
                s.position,
                s.nutrition,
                s.fatigue,
            );
            require(
                expected.get_or_insert(outcome) == &outcome,
                "unequal counterfactual benefit",
            )?;
        }
    }
    Ok(())
}
