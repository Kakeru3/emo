//! Atomic frame application over T06a. Inputs are authenticated by the local
//! fixture owner; this adapter consumes observations, never sends world effects.
use crate::{Life, Receipt, Result, Scene, id};
use persistence::{Commit, Scope, Source, Store, digest};
use postgres::config::Host;
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", try_from = "InputRow")]
pub enum Input {
    Spawn { event_id: String, scene: Scene },
    Observed { receipt: Receipt },
}
// Direct typed fields avoid buffering f64 values through serde's internally
// tagged enum visitor when the workspace enables arbitrary-precision JSON.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputRow {
    kind: String,
    event_id: Option<String>,
    scene: Option<Scene>,
    receipt: Option<Receipt>,
}
impl TryFrom<InputRow> for Input {
    type Error = &'static str;
    fn try_from(row: InputRow) -> std::result::Result<Self, Self::Error> {
        match (row.kind.as_str(), row.event_id, row.scene, row.receipt) {
            ("spawn", Some(event_id), Some(scene), None) => Ok(Self::Spawn { event_id, scene }),
            ("observed", None, None, Some(receipt)) => Ok(Self::Observed { receipt }),
            _ => Err("invalid input kind or fields"),
        }
    }
}
impl Input {
    fn event(&self) -> &str {
        match self {
            Self::Spawn { event_id, .. } => event_id,
            Self::Observed { receipt } => &receipt.event_id,
        }
    }
}
#[derive(Serialize, Deserialize)]
pub struct Saved {
    pub profile: String,
    pub agent: String,
    pub branch: String,
    pub applied_event: String,
    pub state: Life,
}
pub struct Session {
    store: Store,
    url: String,
}
impl Session {
    pub fn connect(url: &str) -> Result<Self> {
        let cfg: postgres::Config = url.parse()?;
        if cfg.get_hosts().is_empty()
            || !cfg.get_hostaddrs().is_empty()
            || !cfg
                .get_hosts()
                .iter()
                .all(|h| matches!(h,Host::Unix(p) if p.is_absolute()))
        {
            return Err("explicit local PostgreSQL socket directory required".into());
        }
        Ok(Self {
            store: Store::connect(url)?,
            url: url.into(),
        })
    }
    pub fn inspect(&mut self, scope: Scope, revision: Option<i64>) -> Result<Saved> {
        let f = self
            .store
            .frame(scope, revision)?
            .ok_or("no saved body frame")?;
        let s: Saved = serde_json::from_slice(&f.state)?;
        if s.profile != "body-life-v1"
            || s.agent != scope.agent_id
            || s.branch != scope.branch_id
            || s.state.revision != f.revision
            || f.inputs != [s.applied_event.clone()]
            || !f.message_ids.is_empty()
        {
            return Err("stored frame lineage/format mismatch".into());
        }
        s.state.validate()?;
        Ok(s)
    }
    pub fn apply(&mut self, scope: Scope, raw: &[u8]) -> Result<Saved> {
        id(scope.agent_id)?;
        id(scope.branch_id)?;
        let input: Input = serde_json::from_slice(raw)?;
        let event = input.event();
        id(event)?;
        let mut guard = postgres::Client::connect(&self.url, postgres::NoTls)?;
        let key = format!("body-life/{}/{}", scope.agent_id, scope.branch_id);
        guard.query_one("SELECT pg_advisory_lock(hashtextextended($1,0))", &[&key])?;
        self.store.init()?;
        let commit_id = format!("body.{event}");
        if let Some(rev) = self.store.committed_revision(scope, &commit_id)? {
            if self.store.input(scope, event)?.as_deref() != Some(raw) {
                return Err("conflicting bytes for previously committed event".into());
            }
            return self.inspect(scope, Some(rev));
        }
        let head = self.store.frame(scope, None)?;
        let state = match (&input, head) {
            (Input::Spawn { scene, .. }, None) => Life::new(scene.clone())?,
            (Input::Observed { receipt }, Some(_)) => {
                self.inspect(scope, None)?.state.next(receipt)?
            }
            _ => return Err("spawn once before applying receipts".into()),
        };
        let pending = self.store.pending_inputs(scope)?;
        if pending.iter().any(|(_, p)| p != event) {
            return Err("recover outstanding original input before advancing".into());
        }
        let w = self.store.acquire(scope)?;
        self.store.ingest(
            w,
            event,
            Source {
                world_id: "body-lab",
                world_epoch: 1,
                world_boot_id: "fixture-v1",
                source_id: "body-events",
                source_boot_id: "input-v1",
                source_seq: state.revision,
            },
            raw,
        )?;
        let saved = Saved {
            profile: "body-life-v1".into(),
            agent: scope.agent_id.into(),
            branch: scope.branch_id.into(),
            applied_event: event.into(),
            state,
        };
        let bytes = serde_json::to_vec(&saved)?;
        self.store.commit(
            w,
            Commit {
                id: &commit_id,
                expected_revision: saved.state.revision - 1,
                state: &bytes,
                digest: digest(&bytes),
                inputs: &[event],
                messages: &[],
            },
        )?;
        self.inspect(scope, Some(saved.state.revision))
    }
    pub fn recover(&mut self, scope: Scope) -> Result<Saved> {
        if let Some((_, event)) = self.store.pending_inputs(scope)?.first() {
            let raw = self
                .store
                .input(scope, event)?
                .ok_or("missing pending input")?;
            self.apply(scope, &raw)
        } else {
            self.inspect(scope, None)
        }
    }
}
