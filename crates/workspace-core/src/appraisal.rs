//! C-020 relevance for one target in one life branch. Group order throughout
//! is fast, mid, slow. No experience credit is created by this module.
use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "emo.relevance-trace.v1";
pub const TAU_SECONDS: [f64; 3] = [2., 120., 7200.];
pub const GAIN: [f64; 3] = [0.20, 0.05, 0.01];
pub const RECALL_SCALE: f64 = 0.2;
pub const CAPACITY: usize = 32;
pub const MAX_MS: u64 = (1 << 53) - 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub agent: String,
    pub branch: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    pub intensity: f64,
    pub importance: f64,
    pub confidence: f64,
}

/// The event and episode identify a previously observed experience. A recall
/// has its own key and strength. Re-sharing it uses the same recall key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Observed {
        event_id: String,
        episode: String,
        evidence_ref: String,
        signal: Signal,
    },
    Recalled {
        key: String,
        event_id: String,
        episode: String,
        signal: Signal,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    pub first_ms: u64,
    pub event: Event,
}

/// Only first applications, in order. A vector also preserves repeated keys
/// on decode so invalid duplicate cursor entries can be detected.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub format: String,
    pub scope: Scope,
    pub sim_ms: u64,
    pub values: [f64; 3],
    pub applied: Vec<Applied>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    pub event: Event,
    pub first_ms: u64,
    pub duplicate: bool,
    pub impulse: [f64; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Update {
    pub dt_ms: u64,
    pub continuous: f64,
    pub rho: [f64; 3],
    pub before: [f64; 3],
    pub deliveries: Vec<Delivery>,
    pub after: [f64; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Snapshot,
    Id,
    Range,
    Capacity,
    Clock,
    Collision,
    UngroundedRecall,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "relevance trace: {self:?}")
    }
}
impl std::error::Error for Error {}

fn ids(fields: &[&str]) -> Result<(), Error> {
    for id in fields {
        if id.len() > 128
            || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        {
            return Err(Error::Id);
        }
    }
    Ok(())
}

fn unit(fields: &[f64]) -> Result<(), Error> {
    fields
        .iter()
        .all(|v| (0.0..=1.).contains(v))
        .then_some(())
        .ok_or(Error::Range)
}

impl Event {
    // The bool separates the two namespaces even if the text keys coincide.
    fn key(&self) -> (bool, &str) {
        match self {
            Self::Observed { event_id, .. } => (false, event_id),
            Self::Recalled { key, .. } => (true, key),
        }
    }

    fn impulse(&self, at: u64, applied: &[Applied]) -> Result<[f64; 3], Error> {
        let (s, scale) = match self {
            Self::Observed {
                event_id,
                episode,
                evidence_ref,
                signal,
            } => {
                ids(&[event_id, episode, evidence_ref])?;
                (signal, 1.)
            }
            Self::Recalled {
                key,
                event_id,
                episode,
                signal,
            } => {
                ids(&[key, event_id, episode])?;
                let grounded=applied.iter().any(|a| {
                    a.first_ms<at && matches!(
                        &a.event,
                        Self::Observed {event_id:id, episode:memory, ..} if id == event_id && memory == episode
                    )
                });
                if !grounded {
                    return Err(Error::UngroundedRecall);
                }
                (signal, RECALL_SCALE)
            }
        };
        unit(&[s.intensity, s.importance, s.confidence])?;
        Ok(GAIN.map(|gain| s.intensity * s.importance * s.confidence * gain * scale))
    }
}

#[derive(Clone, Debug)]
pub struct Relevance(Snapshot);

impl Relevance {
    pub fn new(scope: Scope, sim_ms: u64) -> Result<Self, Error> {
        if sim_ms > MAX_MS {
            return Err(Error::Clock);
        }
        ids(&[&scope.agent, &scope.branch, &scope.target])?;
        Ok(Self(Snapshot {
            format: FORMAT.into(),
            scope,
            sim_ms,
            values: [0.; 3],
            applied: Vec::new(),
        }))
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.0
    }

    /// Structural validation. The caller must also bind this snapshot to its
    /// authenticated history, including the expected time and cursor contents.
    pub fn restore(scope: &Scope, snapshot: Snapshot) -> Result<Self, Error> {
        if scope != &snapshot.scope || snapshot.format != FORMAT {
            return Err(Error::Snapshot);
        }
        ids(&[&scope.agent, &scope.branch, &scope.target])?;
        unit(&snapshot.values)?;
        if snapshot.sim_ms > MAX_MS {
            return Err(Error::Clock);
        }
        let mut last = 0;
        let mut count = 0;
        let mut keys = std::collections::BTreeSet::new();
        for (i, a) in snapshot.applied.iter().enumerate() {
            if a.first_ms == 0 || a.first_ms < last || a.first_ms > snapshot.sim_ms {
                return Err(Error::Clock);
            }
            if !keys.insert(a.event.key()) {
                return Err(Error::Collision);
            }
            count = if a.first_ms == last { count + 1 } else { 1 };
            if count > CAPACITY {
                return Err(Error::Capacity);
            }
            a.event.impulse(a.first_ms, &snapshot.applied[..i])?;
            last = a.first_ms;
        }
        Ok(Self(snapshot))
    }

    /// Advance once for the entire batch. A duplicate contributes zero, even
    /// within the batch. Recalls must refer to an earlier logical instant.
    /// Select up to [CAPACITY] inputs before calling. An oversized batch is
    /// rejected as a whole, leaving queuing and prioritization to the caller.
    pub fn advance(
        &mut self,
        sim_ms: u64,
        continuous: f64,
        events: &[Event],
    ) -> Result<Update, Error> {
        if sim_ms > MAX_MS {
            return Err(Error::Clock);
        }
        if events.len() > CAPACITY {
            return Err(Error::Capacity);
        }
        let s = &mut self.0;
        let dt_ms = sim_ms
            .checked_sub(s.sim_ms)
            .filter(|dt| *dt > 0)
            .ok_or(Error::Clock)?;
        unit(&[continuous])?;
        let rho = TAU_SECONDS.map(|tau| (-(dt_ms as f64 / 1000.) / tau).exp());
        let before = s.values;
        let mut staged: Vec<Applied> = Vec::new();
        let mut deliveries = Vec::new();
        let mut sum = [0.; 3];
        for event in events {
            let impulse = event.impulse(sim_ms, &s.applied)?;
            let prior = s
                .applied
                .iter()
                .chain(&staged)
                .find(|a| a.event.key() == event.key());
            let (first_ms, duplicate, impulse) = if let Some(a) = prior {
                if &a.event != event {
                    return Err(Error::Collision);
                }
                (a.first_ms, true, [0.; 3])
            } else {
                staged.push(Applied {
                    first_ms: sim_ms,
                    event: event.clone(),
                });
                (sim_ms, false, impulse)
            };
            for (total, x) in sum.iter_mut().zip(impulse) {
                *total += x;
            }
            deliveries.push(Delivery {
                event: event.clone(),
                first_ms,
                duplicate,
                impulse,
            });
        }
        let after = std::array::from_fn(|i| {
            (rho[i] * before[i] + (1. - rho[i]) * continuous + sum[i]).clamp(0., 1.)
        });
        s.applied.extend(staged);
        s.sim_ms = sim_ms;
        s.values = after;
        Ok(Update {
            dt_ms,
            continuous,
            rho,
            before,
            deliveries,
            after,
        })
    }
}
