//! active-target-appraisal-reference 1. One synthetic individual, one clock
//! and one set of weights across all targets. See ACTIVE_TARGETS.md.
use super::*;
mod bindings;

pub const ACTIVE_CAPACITY: usize = 64;
pub const FORMAT: &str = "emo.active-target-appraisal-reference.v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub agent_id: String,
    pub branch_id: String,
    pub run_id: String,
    pub world_id: String,
    pub world_epoch: u64,
    pub world_boot_id: String,
    pub body_ref: String,
    pub embodiment_epoch: u64,
}
impl From<&Scope> for Identity {
    fn from(s: &Scope) -> Self {
        Self {
            agent_id: s.agent_id.clone(),
            branch_id: s.branch_id.clone(),
            run_id: s.run_id.clone(),
            world_id: s.world_id.clone(),
            world_epoch: s.world_epoch,
            world_boot_id: s.world_boot_id.clone(),
            body_ref: s.body_ref.clone(),
            embodiment_epoch: s.embodiment_epoch,
        }
    }
}
impl Identity {
    pub fn scope(&self, target_ref: String, target_kind: TargetKind) -> Scope {
        Scope {
            agent_id: self.agent_id.clone(),
            branch_id: self.branch_id.clone(),
            run_id: self.run_id.clone(),
            world_id: self.world_id.clone(),
            world_epoch: self.world_epoch,
            world_boot_id: self.world_boot_id.clone(),
            body_ref: self.body_ref.clone(),
            embodiment_epoch: self.embodiment_epoch,
            target_ref,
            target_kind,
        }
    }
}

/// One original per ID, including archived targets. Only the active array
/// projects omitted targets to the current instant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Population {
    pub at: Stamp,
    pub weights: Axes<f64>,
    pub next: Signals,
    pub originals: BTreeMap<String, State>,
    pub active: Vec<TargetAppraisalState>,
    pub archived: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    pub previous_access: Option<Stamp>,
    pub was_archived: bool,
    /// Pure decay before this cycle's normal 100 ms integration.
    pub idle_ms: u64,
    pub next: Signals,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    pub at: Stamp,
    pub rows: Vec<Cycle>,
    pub weights: Weights,
    pub evaluated: BTreeMap<String, Evaluation>,
    pub newly_archived: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointAnchor {
    pub format: String,
    pub identity: Identity,
    pub profile_sha256: [u8; 32],
    pub at: Stamp,
    pub sha256: [u8; 32],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Checkpoint {
    format: String,
    identity: Identity,
    profile: SyntheticProfile,
    state: Population,
    journal: Vec<Batch>,
}

#[derive(Clone, Debug)]
pub struct ActiveTargets(Checkpoint);

impl ActiveTargets {
    pub fn new(identity: Identity, profile: SyntheticProfile) -> Result<Self> {
        identity
            .scope(identity.agent_id.clone(), TargetKind::SelfTarget)
            .validate()?;
        profile.validate()?;
        Ok(Self(Checkpoint {
            format: FORMAT.into(),
            identity,
            profile,
            state: Population {
                at: Stamp {
                    revision: 1,
                    core_step: 0,
                    time: Time::default(),
                },
                weights: UNIFORM_WEIGHTS.map(f64::from),
                next: Signals::default(),
                originals: BTreeMap::new(),
                active: vec![],
                archived: vec![],
            },
            journal: vec![],
        }))
    }

    pub fn state(&self) -> &Population {
        &self.0.state
    }

    pub fn journal(&self) -> &[Batch] {
        &self.0.journal
    }

    /// Only real evaluations, with their original stamps.
    pub fn inputs<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Cycle> {
        self.journal().iter().filter_map(move |b| {
            let index = b
                .rows
                .binary_search_by(|row| row.scope.target_ref.as_str().cmp(id))
                .ok()?;
            Some(&b.rows[index])
        })
    }

    /// Stage the entire batch, including all cross-target bindings, before
    /// publishing any evidence, clock, weight or membership changes.
    pub fn advance(&mut self, at: Stamp, mut rows: Vec<Cycle>) -> Result<&Population> {
        let prior = self.state();
        check(at == prior.at.next(at.time.world_ms)?, Error::Clock)?;
        rows.sort_by(|a, b| a.scope.target_ref.cmp(&b.scope.target_ref));
        bindings::batch(prior, &self.0.identity, at, &rows)?;
        let weights = State::reweight(prior.at, prior.weights, &prior.next)?;
        let mut staged = Population {
            at,
            weights: weights.current,
            next: Signals::default(),
            originals: prior.originals.clone(),
            active: vec![],
            archived: vec![],
        };
        let archived: BTreeSet<_> = prior.archived.iter().collect();
        let mut evaluated = BTreeMap::new();
        for row in &rows {
            let id = &row.scope.target_ref;
            let previous_access = prior.originals.get(id).map(|s| s.at);
            let target = match staged.originals.entry(id.clone()) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => e.insert(
                    Appraiser::new(row.scope.clone(), self.0.profile.clone())?
                        .0
                        .state,
                ),
            };
            let idle_ms = if previous_access.is_some() {
                decay(&mut target.projection, prior.at.time.ai_ms)?
            } else {
                0
            };
            // The last real assessment stays in the journal. The evaluation
            // clock and weights for this step belong to the whole individual.
            target.at = prior.at;
            target.weights = prior.weights;
            let history: Vec<_> = self.inputs(id).cloned().collect();
            target.step(row, &history, Some(weights.clone()))?;
            let next = &target.audit.next;
            aggregate(&mut staged.next, next);
            evaluated.insert(
                id.clone(),
                Evaluation {
                    previous_access,
                    was_archived: archived.contains(id),
                    idle_ms,
                    next: next.clone(),
                },
            );
        }
        bindings::owners(&staged.originals)?;
        staged.project()?;
        let newly_archived = staged
            .archived
            .iter()
            .filter(|id| !archived.contains(id))
            .cloned()
            .collect();
        self.0.journal.push(Batch {
            at,
            rows,
            weights,
            evaluated,
            newly_archived,
        });
        self.0.state = staged;
        Ok(self.state())
    }

    pub fn save(&self) -> Result<(CheckpointAnchor, Vec<u8>)> {
        let bytes = serde_json::to_vec(&self.0).map_err(|_| Error::Snapshot)?;
        let anchor = CheckpointAnchor {
            format: FORMAT.into(),
            identity: self.0.identity.clone(),
            profile_sha256: profile_digest(&self.0.profile)?,
            at: self.state().at,
            sha256: persistence::digest(&bytes),
        };
        Ok((anchor, bytes))
    }

    pub fn restore(anchor: &CheckpointAnchor, bytes: &[u8]) -> Result<Self> {
        check(persistence::digest(bytes) == anchor.sha256, Error::Digest)?;
        let saved: Checkpoint = serde_json::from_slice(bytes).map_err(|_| Error::Snapshot)?;
        check(
            anchor.format == FORMAT
                && saved.format == FORMAT
                && anchor.identity == saved.identity
                && anchor.profile_sha256 == profile_digest(&saved.profile)?
                && anchor.at == saved.state.at
                && anchor.at.core_step == saved.journal.len() as u64,
            Error::Snapshot,
        )?;
        // All inputs (including zero-row steps) must regenerate the exact
        // canonical bytes. The verifier is discarded, never applied again.
        let mut verifier = Self::new(saved.identity.clone(), saved.profile.clone())?;
        for batch in &saved.journal {
            verifier.advance(batch.at, batch.rows.clone())?;
        }
        check(verifier.save()?.1 == bytes, Error::Snapshot)?;
        Ok(Self(saved))
    }
}

fn profile_digest(p: &SyntheticProfile) -> Result<[u8; 32]> {
    Ok(persistence::digest(
        &serde_json::to_vec(p).map_err(|_| Error::Snapshot)?,
    ))
}

fn aggregate(max: &mut Signals, row: &Signals) {
    for (dest, value) in [
        (&mut max.approach_pull, row.approach_pull),
        (&mut max.obligation_gap, row.obligation_gap),
        (&mut max.commitment_urgency, row.commitment_urgency),
        (&mut max.project_urgency, row.project_urgency),
        (&mut max.project_block, row.project_block),
    ] {
        if let Some(x) = value {
            maximize(dest, x);
        }
    }
}

impl Population {
    fn project(&mut self) -> Result {
        let mut ranked: Vec<_> = self.originals.values().collect();
        ranked.sort_by_key(|s| (std::cmp::Reverse(s.at.time.ai_ms), &s.scope.target_ref));
        for (rank, s) in ranked.into_iter().enumerate() {
            if rank >= ACTIVE_CAPACITY {
                self.archived.push(s.scope.target_ref.clone());
                continue;
            }
            let mut view = s.projection.clone();
            if s.at != self.at {
                decay(&mut view, self.at.time.ai_ms)?;
                view.current = TargetAppraisalState::initial(&s.scope).current;
                view.current.calculated_sim_time_ms = self.at.time.ai_ms;
            }
            self.active.push(view);
        }
        Ok(())
    }
}

// Both callers start from a copy of the last actual evaluation. Only
// Frame::integrate writes an access or changes evidence.
fn decay(p: &mut TargetAppraisalState, until: u64) -> Result<u64> {
    let elapsed = until
        .checked_sub(p.last_accessed_sim_time_ms)
        .ok_or(Error::Clock)?;
    if elapsed > 0 {
        for trace in [&mut p.fast, &mut p.mid, &mut p.slow] {
            let rho = (-(elapsed as f32) / trace.tau_ms as f32).exp();
            trace.values = trace.values.array().map(|x| x * rho).into();
            trace.confidence = trace.confidence.array().map(|x| x * rho).into();
            trace.input_missing_mask = [true; 12].into();
            trace.last_update_sim_time_ms = until;
        }
    }
    Ok(elapsed)
}
