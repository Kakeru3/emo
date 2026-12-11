use super::model::{Ballot, Clock, Vote};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Interpretation {
    /// Latest witnessed direct position for every named party; null means no statement.
    pub positions: BTreeMap<String, Option<String>>,
    pub first_concurrence: Option<Boundary>,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Boundary {
    pub event_id: String,
    pub clock: Clock,
    pub supporting_events: BTreeMap<String, String>,
}
#[derive(Clone, Default)]
struct State {
    answer: Interpretation,
    yes: BTreeSet<String>,
}
impl State {
    fn new(parties: &BTreeSet<String>) -> Self {
        Self {
            answer: Interpretation {
                positions: parties.iter().map(|p| (p.clone(), None)).collect(),
                first_concurrence: None,
            },
            ..Self::default()
        }
    }
    fn apply(&mut self, b: &Ballot) {
        self.answer
            .positions
            .insert(b.actor.clone(), Some(b.id.clone()));
        if b.vote == Vote::Assent {
            self.yes.insert(b.actor.clone());
        } else {
            self.yes.remove(&b.actor);
        }
        if self.answer.first_concurrence.is_none() && self.yes.len() == self.answer.positions.len()
        {
            self.answer.first_concurrence = Some(Boundary {
                event_id: b.id.clone(),
                clock: b.clock,
                supporting_events: self
                    .answer
                    .positions
                    .iter()
                    .map(|(p, id)| {
                        (
                            p.clone(),
                            id.clone().expect("every required party assented"),
                        )
                    })
                    .collect(),
            });
        }
    }
}
#[derive(Default)]
pub struct Answers {
    pub alternatives: BTreeSet<Interpretation>,
    pub extensions: usize,
    pub nodes: usize,
}
struct Search<'a> {
    votes: &'a [Ballot],
    before: Vec<u16>,
    answers: Answers,
}
impl Search<'_> {
    fn visit(&mut self, seen: u16, state: &State) -> Option<()> {
        self.answers.nodes += 1;
        if self.answers.nodes > 20_000 {
            return None;
        }
        if seen.count_ones() as usize == self.votes.len() {
            self.answers.extensions += 1;
            self.answers.alternatives.insert(state.answer.clone());
            return (self.answers.alternatives.len() <= 256).then_some(());
        }
        for i in 0..self.votes.len() {
            let bit = 1u16 << i;
            if seen & bit == 0 && self.before[i] & !seen == 0 {
                let mut next = state.clone();
                next.apply(&self.votes[i]);
                self.visit(seen | bit, &next)?;
            }
        }
        Some(())
    }
}
pub fn enumerate(parties: &BTreeSet<String>, votes: &[Ballot]) -> Option<Answers> {
    let mut state = State::new(parties);
    let mut ordered: Vec<_> = votes.iter().collect();
    ordered.sort_by_key(|v| v.clock);
    if ordered.windows(2).all(|p| p[0].clock.before(p[1].clock)) {
        for b in ordered {
            state.apply(b);
        }
        return Some(Answers {
            alternatives: BTreeSet::from([state.answer]),
            extensions: 1,
            nodes: votes.len() + 1,
        });
    }
    if votes.len() > 12 {
        return None;
    }
    let before = votes
        .iter()
        .map(|v| {
            votes
                .iter()
                .enumerate()
                .filter(|(_, w)| w.clock.before(v.clock))
                .fold(0, |mask, (i, _)| mask | 1u16 << i)
        })
        .collect();
    let mut search = Search {
        votes,
        before,
        answers: Answers::default(),
    };
    search.visit(0, &state)?;
    Some(search.answers)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_permutations_of_three_ballots() {
        let actors = ["a", "b"];
        let parties = actors.map(String::from).into_iter().collect();
        let clocks = [
            [(1, 1), (2, 2), (3, 3)],
            [(1, 2), (2, 1), (3, 3)],
            [(1, 1), (2, 2), (2, 2)],
            [(1, 3), (2, 2), (3, 1)],
            [(2, 2), (2, 2), (2, 2)],
        ];
        for layout in clocks {
            for mask in 0..8 {
                for responses in 0..27usize {
                    let votes: Vec<_> = (0..3)
                        .map(|i| Ballot {
                            actor: actors[(mask >> i) & 1].into(),
                            id: i.to_string(),
                            clock: Clock {
                                world_ms: layout[i].0,
                                ai_ms: layout[i].1,
                            },
                            vote: [Vote::Assent, Vote::Decline, Vote::Defer]
                                [responses / 3usize.pow(i as u32) % 3],
                        })
                        .collect();
                    let mut expected = BTreeSet::new();
                    let mut count = 0;
                    for p in [
                        [0, 1, 2],
                        [0, 2, 1],
                        [1, 0, 2],
                        [1, 2, 0],
                        [2, 0, 1],
                        [2, 1, 0],
                    ] {
                        if (0..3).any(|i| {
                            (i + 1..3).any(|j| {
                                let (early, late) = (layout[p[i]], layout[p[j]]);
                                early != late && late.0 <= early.0 && late.1 <= early.1
                            })
                        }) {
                            continue;
                        }
                        count += 1;
                        let latest = |who: &str, n: usize| {
                            p[..n]
                                .iter()
                                .rev()
                                .map(|&i| &votes[i])
                                .find(|v| v.actor == who)
                        };
                        let boundary = (1..=3)
                            .find(|&n| {
                                actors
                                    .iter()
                                    .all(|a| latest(a, n).is_some_and(|v| v.vote == Vote::Assent))
                            })
                            .map(|n| {
                                let v = &votes[p[n - 1]];
                                Boundary {
                                    clock: v.clock,
                                    event_id: v.id.clone(),
                                    supporting_events: actors
                                        .iter()
                                        .map(|a| (a.to_string(), latest(a, n).unwrap().id.clone()))
                                        .collect(),
                                }
                            });
                        expected.insert(Interpretation {
                            positions: actors
                                .iter()
                                .map(|a| (a.to_string(), latest(a, 3).map(|v| v.id.clone())))
                                .collect(),
                            first_concurrence: boundary,
                        });
                    }
                    let actual = enumerate(&parties, &votes).unwrap();
                    assert_eq!(actual.alternatives, expected);
                    assert_eq!(actual.extensions, count);
                }
            }
        }
    }
}
