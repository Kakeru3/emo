//! Observation-only forks for the single-request study. The source key is custody metadata.
use super::*;
use emo_training_data::{ObservedWorld, Split};

pub const VALIDATION_SEED: u64 = 0x08c190f49a781814;
pub fn registered_origin(t: u64) -> bool {
    t <= 799 && matches!(t % 100, 98 | 99)
}

#[derive(Clone)]
pub struct Prefix {
    world: ObservedWorld,
    history: History,
    spec: Spec,
}
pub struct Branch {
    state: Prefix,
    origin: u64,
    request: Action,
}

impl Prefix {
    pub fn new(spec: Spec) -> Result<Self> {
        let seed = match spec.split() {
            Split::Train => SEED,
            Split::Validation => VALIDATION_SEED,
            Split::Test => return Err("test families are sealed".into()),
        };
        if spec.history >= 40 || spec != Spec::standard(Kind::Long, spec.history, seed) {
            return Err("unregistered single-request source".into());
        }
        let mut history = History::new(spec.history);
        history.kind = Kind::Long;
        history.previous = if spec.split() == Split::Train {
            digest(&(emo_training_data::FORMAT, spec.history, SEED, "long"))
        } else {
            digest(&("emo.c040.single-request.v1/validation", spec))
        };
        Ok(Self {
            world: ObservedWorld::new(spec)?,
            history,
            spec,
        })
    }
    pub fn tick(&self) -> u64 {
        self.world.tick()
    }
    fn observe(&mut self, origin: Option<(u64, Action)>) -> Result<(Observation, Verified)> {
        let next = self.tick() + 1;
        let request = origin.and_then(|(t, a)| (next == t + 1).then_some(a));
        let input = self.world.advance(request).ok_or("source exhausted")?;
        let mut verified = encode_present(&mut self.history, self.spec, next, &input)?;
        verified.0.source = SourceKey::C040SingleRequestV1 {
            history: self.spec.history,
            seed: self.spec.dataset_seed,
            origin,
            tick: next,
        };
        Ok((input, verified))
    }
    pub fn advance(&mut self) -> Result<(Observation, Verified)> {
        if self.tick() >= 799 {
            return Err("end of registered prefix".into());
        }
        self.observe(None)
    }
    pub fn fork(&self, request: Action) -> Result<Branch> {
        if !registered_origin(self.tick()) || !matches!(request, Action::Eat | Action::Rest) {
            return Err("unregistered request or origin".into());
        }
        Ok(Branch {
            state: self.clone(),
            origin: self.tick(),
            request,
        })
    }
}
impl Branch {
    pub fn advance(&mut self) -> Result<(Observation, Verified)> {
        if self.state.tick() >= self.origin + 10 {
            return Err("end of registered response".into());
        }
        self.state.observe(Some((self.origin, self.request)))
    }
}
pub(crate) fn reconstruct(
    history: u32,
    seed: u64,
    origin: Option<(u64, Action)>,
    tick: u64,
) -> Result<Verified> {
    let mut prefix = Prefix::new(Spec::standard(Kind::Long, history, seed))?;
    let t = origin.map_or(tick, |o| o.0);
    if t == 0
        || t > 799
        || origin.is_some_and(|(t, _)| !registered_origin(t) || tick <= t || tick > t + 10)
    {
        return Err("invalid single-request clock".into());
    }
    for _ in 1..t {
        prefix.advance()?;
    }
    let (_, mut snapshot) = prefix.advance()?;
    if let Some((_, a)) = origin {
        let mut b = prefix.fork(a)?;
        for _ in t..tick {
            snapshot = b.advance()?.1;
        }
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generator_and_reconstruction_reject_every_test_family_and_wrong_seed() {
        for family in [9, 19, 29, 39] {
            for seed in [SEED, VALIDATION_SEED] {
                assert!(Prefix::new(Spec::standard(Kind::Long, family, seed)).is_err());
                assert!(reconstruct(family, seed, None, 99).is_err());
                assert!(reconstruct(family, seed, Some((98, Action::Eat)), 108).is_err());
            }
        }
        for family in [8, 18, 28, 38] {
            assert!(reconstruct(family, SEED, None, 1).is_err());
        }
        assert!(reconstruct(0, VALIDATION_SEED, None, 1).is_err());
    }

    #[test]
    fn train_saturation_and_missing_receipt_preserve_both_endpoints() {
        // Independent train oracle, last pair of family 36 and sixth pair at phase 99 of 37.
        for (family, tick, receipt, start, rest) in
            [(36, 799, None, 991, 990), (37, 599, Some(true), 990, 989)]
        {
            let mut p = Prefix::new(Spec::standard(Kind::Long, family, SEED)).unwrap();
            for _ in 1..tick {
                p.advance().unwrap();
            }
            let (input, _) = p.advance().unwrap();
            assert_eq!((input.nutrition, input.fatigue), (Some(start), Some(0)));
            for (request, nutrition) in [(Action::Rest, rest), (Action::Eat, 1000)] {
                let mut fork = p.fork(request).unwrap();
                let (first, _) = fork.advance().unwrap();
                assert_eq!((first.action, first.receipt), (request, receipt));
                for _ in 2..10 {
                    fork.advance().unwrap();
                }
                let (last, _) = fork.advance().unwrap();
                assert_eq!((last.nutrition, last.fatigue), (Some(nutrition), Some(0)));
                assert_eq!(p.tick(), tick);
            }
        }
    }

    #[test]
    fn strict_split_and_single_request_are_bound_to_observation_clock() {
        for (family, seed) in [
            (9, SEED),
            (39, VALIDATION_SEED),
            (8, SEED),
            (7, VALIDATION_SEED),
            (40, SEED),
        ] {
            assert!(Prefix::new(Spec::standard(Kind::Long, family, seed)).is_err());
        }
        let spec = Spec::standard(Kind::Long, 0, SEED);
        let mut normal = CycleStream::new(spec).unwrap();
        let mut p = Prefix::new(spec).unwrap();
        for t in 1..=399 {
            let (a, s) = normal.next().unwrap().unwrap();
            let (o, f) = p.advance().unwrap();
            assert_eq!(a.input, o);
            assert_eq!(s.0.slots, f.0.slots);
            assert_eq!(s.0.source_digest, f.0.source_digest);
            if t == 98 || t == 99 || t == 199 || t == 399 {
                let mut ends = vec![];
                for action in [Action::Eat, Action::Rest] {
                    let mut b = p.fork(action).unwrap();
                    let (first, mut obs) = b.advance().unwrap();
                    assert_eq!(first.action, action);
                    if t == 99 {
                        assert_eq!(first.receipt, Some(false));
                    }
                    for _ in 2..=10 {
                        obs = b.advance().unwrap().1;
                    }
                    let last = match &obs.0.slots[1].content {
                        Content::Body(v) => [v[0], v[7]],
                        _ => panic!(),
                    };
                    assert!(b.advance().is_err());
                    let mut forged = obs.0.clone();
                    forged.sim_ms += 100;
                    assert!(crate::verify(&forged).is_err());
                    if t == 399 {
                        let mut overwritten = obs.0.clone();
                        overwritten.slots[1].content = Content::Body([Some(0.987); 16]);
                        assert!(crate::verify(&overwritten).is_err());
                        let mut changed = obs.0.clone();
                        changed.source = SourceKey::C040SingleRequestV1 {
                            history: 0,
                            seed: SEED,
                            origin: Some((
                                399,
                                if action == Action::Eat {
                                    Action::Rest
                                } else {
                                    Action::Eat
                                },
                            )),
                            tick: 409,
                        };
                        assert!(crate::verify(&changed).is_err());
                    }
                    ends.push(last);
                }
                if t == 98 || t == 99 {
                    assert_eq!(ends[0], ends[1]);
                }
                if t == 199 {
                    assert_eq!(ends[0][1], None);
                }
                if t == 399 {
                    assert_eq!(
                        ends,
                        [[Some(0.630), Some(0.273)], [Some(0.616), Some(0.260)]]
                    );
                }
            }
        }
    }
}
