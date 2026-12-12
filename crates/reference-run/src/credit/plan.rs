//! Frozen experiment. The two synthetic Q priors describe a possible energy
//! gain and a possible avoided hazard. Neither is a measured result. The
//! unqualified energy head is scored separately, never as a qualified policy.
use super::*;
use value_formation::choice::Candidate;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Reading {
    Low,
    Regular,
    NoConfidence,
    Missing,
    NoCause,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Step {
    Select { exposed: bool },
    Unknown,
    Receive(Reading),
    Reconsider,
    Alias,
    Activity,
    Hear,
    SelfReport,
    Infer,
    Recall,
    Imagine,
    Advance,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Profile {
    pub setup: head::Setup,
    pub initial_energy: i32,
    pub names: [String; 2],
    pub places: [String; 2],
    pub contexts: [String; 2],
    pub prefix: String,
    pub schedule: Vec<(u64, Step)>,
}
impl Profile {
    /// The archive scopes are ordinary, separately completed reference runs.
    pub fn experiment(permuted: bool, zero_control: bool) -> Self {
        use Step::*;
        let mut schedule = Vec::new();
        if zero_control {
            for i in 1..=20 {
                schedule.push((1000 * i - 100, Select { exposed: true }));
                schedule.push((1000 * i, Receive(Reading::Regular)));
            }
            schedule.extend([(599_999, Advance), (600_000, Advance), (1_200_000, Advance)]);
        } else {
            schedule.extend([
                (100, Select { exposed: true }),
                (200, Unknown),
                (300, Receive(Reading::Low)),
                (400, Reconsider),
                (500, Alias),
                (600, Activity),
                (700, Hear),
                (800, SelfReport),
                (900, Infer),
                (1000, Recall),
                (1100, Imagine),
            ]);
            for (i, quality) in [Reading::NoConfidence, Reading::Missing, Reading::NoCause]
                .into_iter()
                .enumerate()
            {
                let t = 1200 + i as u64 * 200;
                schedule.push((t, Select { exposed: false }));
                schedule.push((t + 100, Receive(quality)));
            }
            for n in 2..=72 {
                let t = match n {
                    2..=19 => n * 1000,
                    20 => 599_000,
                    21..=39 => 580_000 + n * 1000,
                    _ => 1_161_000 + n * 1000,
                };
                schedule.push((
                    if n == 21 { 600_000 } else { t - 100 },
                    Select {
                        exposed: n % 2 != 0,
                    },
                ));
                schedule.push((t, Receive(Reading::Regular)));
                match n {
                    19 => schedule.extend([59_999, 60_000, 60_001, 120_000].map(|t| (t, Advance))),
                    20 => schedule.push((599_001, Advance)),
                    39 => schedule
                        .extend([658_999, 659_000, 659_001, 1_200_000].map(|t| (t, Advance))),
                    40 | 72 => schedule.push((t + 1, Advance)),
                    _ => {}
                }
            }
        }
        let scope = |s: &str| head::Scope {
            agent: s.into(),
            branch: "life".into(),
        };
        let labels = |x: [&str; 2]| x.map(String::from);
        Self {
            setup: head::Setup {
                fresh: scope(if zero_control {
                    "control"
                } else if permuted {
                    "r17"
                } else {
                    "resident"
                }),
                replay: scope("archive"),
                heldout: scope("validation"),
            },
            initial_energy: if zero_control { 900 } else { 400 },
            names: labels(if permuted { ["z", "a"] } else { ["a", "z"] }),
            places: labels(if permuted {
                ["garden", "shelter"]
            } else {
                ["shelter", "garden"]
            }),
            contexts: labels(if permuted {
                ["red", "blue"]
            } else {
                ["blue", "red"]
            }),
            prefix: if permuted { "y".into() } else { "x".into() },
            schedule,
        }
    }
    pub fn destinations(&self, exposed: bool) -> [TargetContext; 2] {
        self.places.clone().map(|target| TargetContext {
            target,
            context: Context {
                id: self.contexts[exposed as usize].clone(),
                version: "1".into(),
            },
        })
    }
    pub(super) fn contracts(&self) -> Result<(MethodRegistry, BTreeSet<BindingRule>)> {
        self.validate()?;
        let mut methods: MethodRegistry = Default::default();
        let mut rules = BTreeSet::new();
        for axis in [0, 6] {
            methods[axis].insert(method(axis));
            for exposed in [false, true] {
                for destination in self.destinations(exposed) {
                    rules.insert(BindingRule {
                        attribution_target: target(axis).into(),
                        contract_ref: method(axis).id,
                        axis,
                        destination,
                    });
                }
            }
        }
        Ok((methods, rules))
    }
    pub(super) fn candidates(&self, energy: i32) -> [Candidate; 2] {
        [0, 1].map(|i| {
            let mut q = [0.; 8];
            q[i] = if i == 0 { 0.98 } else { 0.97 };
            Candidate {
                id: self.names[i].clone(),
                q,
                predicted_uncertainty: 0.,
                interruption_cost: 0.,
                permitted: true,
                emergency_allowed: true,
                feasible: if i == 0 { energy < 1000 } else { energy > 0 },
            }
        })
    }
}
pub(super) fn target(axis: usize) -> &'static str {
    if axis == 0 {
        "energy"
    } else {
        "chosen-activity"
    }
}
pub(super) fn method(axis: usize) -> Method {
    Method {
        id: if axis == 0 {
            crate::research::METHOD
        } else {
            "accepted-and-completed-activity"
        }
        .into(),
        version: "1".into(),
        normalization_version: "1".into(),
    }
}
impl Profile {
    /// Reject a contradictory cut or identity before dispatching any action.
    pub fn validate(&self) -> Result<()> {
        for pair in [&self.names, &self.places, &self.contexts] {
            ensure(pair[0] != pair[1], "duplicate profile names")?;
            for x in pair {
                crate::id(x)?;
            }
        }
        crate::id(&self.prefix)?;
        head::State::new(self.setup.clone(), 0)?;
        ensure(
            self.prefix.len() <= 80
                && (0..=1000).contains(&self.initial_energy)
                && self.schedule.first().is_some_and(|s| s.0 > 0)
                && self.schedule.windows(2).all(|s| s[0].0 < s[1].0),
            "invalid identity, energy or schedule",
        )?;
        let (mut open, mut gap, mut measured, mut alias, mut completed) =
            (false, false, false, false, false);
        for (_, step) in &self.schedule {
            match step {
                Step::Select { .. } if !open => {
                    (open, gap, measured, alias, completed) = (true, false, false, false, false)
                }
                Step::Unknown if open && !gap => gap = true,
                Step::Receive(q) if open => {
                    open = false;
                    measured = matches!(q, Reading::Regular | Reading::Low);
                }
                Step::Alias if measured && !alias => alias = true,
                Step::Activity if alias && !completed => completed = true,
                Step::Reconsider if measured => {}
                Step::Hear | Step::SelfReport | Step::Infer | Step::Recall | Step::Imagine
                    if open || measured => {}
                Step::Advance => {}
                _ => return Err("invalid causal order in credit schedule".into()),
            }
        }
        Ok(())
    }
}
