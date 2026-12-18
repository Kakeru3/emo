//! Evidence supplied by the trusted host, independently of the RPC.
//! Local JSON describes synthetic records, never additions to schema 05.
use super::*;
use crate::wire::{AgentScope, EpochFence, StreamCursor, WorldBinding};
use emo_contracts::{ContractError, json_schema_equal, parse_bounded_json, safe_integer, sha256};
use serde_json::{Value, json};

pub const INTENT: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/ActionIntent";

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub scope: AgentScope,
    pub run: String,
    pub fence: EpochFence,
    pub world: WorldBinding,
    pub gateway_boot: String,
    pub receiver: String,
    pub connection: String,
    pub login: String,
    pub reservation: String,
    pub body: String,
    pub domain: String,
}

impl Binding {
    pub(super) fn same_receiver(&self, other: &Self) -> bool {
        // A goal change alone does not redirect the original stop.
        let mut physical = other.clone();
        physical.fence.goal_epoch = self.fence.goal_epoch;
        self == &physical
    }

    pub(super) fn contains(&self, source: &StreamCursor) -> bool {
        source.world_id == self.world.world_id
            && source.world_boot_id == self.world.world_boot_id
            && source.world_epoch == self.world.world_epoch
            && valid_id(&source.source_id)
            && valid_id(&source.source_boot_id)
            && source.source_seq.is_some_and(|n| n <= MAX)
    }

    pub fn value(&self) -> Value {
        json!({
            "agent":self.scope.agent_id, "branch":self.scope.branch_id, "run":self.run,
            "world":[self.world.world_id,self.world.world_epoch,self.world.world_boot_id],
            "epochs":[self.fence.writer_epoch,self.fence.embodiment_epoch,self.fence.goal_epoch],
            "gateway":self.gateway_boot,"receiver":self.receiver, "connection":self.connection,
            "login":self.login,"reservation":self.reservation,"body":self.body,"clock":self.domain
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub message_id: String,
    pub record_id: String,
    pub action_id: String,
    pub step_id: String,
    pub parent_intent_id: String,
    pub goal_ref: String,
}

impl Operation {
    pub fn value(&self) -> Value {
        json!({"message":self.message_id,"record":self.record_id,"action":self.action_id,
            "step":self.step_id,"parent":self.parent_intent_id,"goal":self.goal_ref})
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub body_revision: u64,
    pub alive: bool,
    pub ordinary_survival: bool,
    pub can_act: bool,
    pub food: u8,
    pub inventory: String,
    pub owner: String,
    pub inventory_revision: u64,
    pub selected_slot: u8,
    pub main_hand: bool,
    pub item: String,
    pub ordinary_stack: bool,
    pub count: u8,
    pub off_hand_empty: bool,
    pub goal: String,
    pub goal_revision: u64,
    pub active: bool,
}

impl Facts {
    fn ready(&self, binding: &Binding, operation: &Operation) -> bool {
        self.alive
            && self.ordinary_survival
            && self.can_act
            && self.food < 20
            && self.owner == binding.scope.agent_id
            && self.main_hand
            && (36..=44).contains(&self.selected_slot)
            && self.item == "minecraft:apple"
            && (1..=64).contains(&self.count)
            && self.ordinary_stack
            && self.off_hand_empty
            && self.active
            && self.goal == operation.goal_ref
    }

    pub(super) fn continues(&self, old: &Self) -> bool {
        self.ordinary_survival
            && self.can_act
            && self.food <= 20
            && self.count <= 64
            && self.off_hand_empty
            && self.ordinary_stack
            && self.item == old.item
            && self.goal == old.goal
            && self.active
            && self.goal_revision >= old.goal_revision
            && self.body_revision >= old.body_revision
            && self.inventory_revision >= old.inventory_revision
            && (self.food == old.food || self.body_revision > old.body_revision)
            && (self.count == old.count || self.inventory_revision > old.inventory_revision)
            && [
                self.goal_revision,
                self.body_revision,
                self.inventory_revision,
            ]
            .into_iter()
            .all(|v| v <= MAX)
    }

    fn value(&self) -> Value {
        json!({"body":[self.body_revision,self.alive,self.ordinary_survival,self.can_act,self.food],
            "inventory":[self.inventory,self.owner,self.inventory_revision,self.selected_slot,
                self.main_hand,self.item,self.ordinary_stack,self.count,self.off_hand_empty],
            "goal":[self.goal,self.goal_revision,self.active]})
    }
}

/// One item at a time from a gap-free local ingress stream.
/// MainOn/MainOff refer to the bound body on this connection and hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    OtherSample,
    MainOn,
    MainOff,
    CompetingUse,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub binding: Binding,
    pub ingress: u64,
    pub sync: Option<Sync>,
    pub facts: Option<Facts>,
    pub signal: Signal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub intent: Vec<u8>,
    pub press: Vec<u8>,
    pub release: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub id: String,
    pub revision: u64,
    pub digest: String,
}

#[derive(Clone, Debug)]
pub struct Selection {
    pub binding: Binding,
    pub operation: Operation,
    pub base: Head,
    pub model: String,
    pub config_digest: String,
    pub chosen_ns: u64,
    pub intent_source: StreamCursor,
    pub received_at: String,
    pub own: Reading,
    pub input_id: String,
    pub input: Vec<u8>,
    pub not_before: u64,
    pub expires: u64,
    pub ttl_ms: u64,
    pub plan: Plan,
}

fn local(bytes: &[u8], expected: Value) -> Check {
    let actual = parse_bounded_json(bytes).map_err(|_| Error::LocalRecord)?;
    require(json_schema_equal(&actual, &expected), Error::LocalRecord)
}

impl Selection {
    /// Closed synthetic input at the selection anchor. There are no audit labels.
    pub fn input_value(&self) -> Value {
        json!({
            "type":"own", "record":self.input_id, "binding":self.own.binding.value(),
            "ingress":self.own.ingress, "sync": self.own.sync.as_ref().map(Sync::value),
            "received_at":self.received_at,"applied_revision":self.base.revision,
            "facts":self.own.facts.as_ref().map(Facts::value)
        })
    }

    /// These are local identifiers only. No game instructions are encoded.
    pub fn marker_value(&self, release: bool) -> Value {
        json!({"type":if release {"conditional_release"}else{"press"},
            "binding":self.binding.value(),"operation":self.operation.value(),
            "selected_ns":self.chosen_ns.to_string(), "intent":sha256(&self.plan.intent),
            "hand":"main","slot":self.own.facts.as_ref().map(|f| f.selected_slot)})
    }

    pub(super) fn verify(&self, c: &Contracts, base: &Stored) -> Check {
        let b = &self.binding;
        let a = &self.operation;
        let f = self.own.facts.as_ref().ok_or(Error::Precondition)?;
        let tick = self.own.sync.as_ref().ok_or(Error::Tick)?;
        let src = &self.intent_source;
        require(
            [
                &b.receiver,
                &b.connection,
                &b.login,
                &b.reservation,
                &b.domain,
                &b.gateway_boot,
                &self.input_id,
                &a.message_id,
            ]
            .into_iter()
            .all(|s| valid_id(s))
                && b.contains(src)
                && b.contains(&tick.cursor)
                && (src.source_id != tick.cursor.source_id
                    || src.source_boot_id != tick.cursor.source_boot_id)
                && self.input_id != a.record_id
                && self.own.binding == *b,
            Error::Binding,
        )?;
        require(
            f.ready(b, a) && self.own.signal == Signal::OtherSample,
            Error::Precondition,
        )?;
        require(
            (1..=4000).contains(&self.ttl_ms) && self.not_before < self.expires,
            Error::Limit,
        )?;
        require(
            self.base == base.head
                && base.row.kind == Kind::Anchor
                && base.row.parent.is_none()
                && base.row.status == Status::Selected,
            Error::Head,
        )?;
        base.verify(self, self.chosen_ns)?;
        local(&self.input, self.input_value())?;
        // The anchor already applies this input. Its sample must have arrived
        // by the commit, even when the host selects from that revision later.
        require(tick.domain == b.domain, Error::Tick)?;
        require(
            base.row.committed_ns.is_some_and(|t| tick.received_ns <= t),
            Error::Clock,
        )?;
        let (envelope, p) = c
            .decode_envelope(INTENT, &self.plan.intent)
            .map_err(|e| match e {
                ContractError::PayloadDigest | ContractError::SchemaDigest => Error::Digest,
                ContractError::TooLarge => Error::Size,
                _ => Error::Envelope,
            })?;
        require(envelope.encode_to_vec() == self.plan.intent, Error::Wire)?;
        // Compare all semantic fields against trusted values, including the
        // input clock (not a current tick) and the independent intent source.
        let state = &p["state"];
        let clock = &p["clock"];
        let row = &base.row;
        require(
            p["record_id"] == a.record_id
                && p["action_id"] == a.action_id
                && p["step_id"] == a.step_id
                && p["parent_intent_id"] == a.parent_intent_id
                && p["goal_ref"] == a.goal_ref
                && p["identity"]["agent_id"] == b.scope.agent_id
                && p["identity"]["branch_id"] == b.scope.branch_id
                && p["identity"]["run_id"] == b.run
                && state["agent_id"] == b.scope.agent_id
                && state["branch_id"] == b.scope.branch_id
                && safe_integer(&state["state_revision"]) == Some(self.base.revision)
                && state["model_bundle_id"] == self.model
                && state["config_digest"] == self.config_digest
                && safe_integer(&state["writer_epoch"]) == b.fence.writer_epoch
                && safe_integer(&p["embodiment_epoch"]) == b.fence.embodiment_epoch
                && safe_integer(&p["goal_epoch"]) == b.fence.goal_epoch
                && clock["world_id"] == b.world.world_id
                && clock["world_boot_id"] == b.world.world_boot_id
                && safe_integer(&clock["world_epoch"]) == b.world.world_epoch
                && safe_integer(&clock["core_step"]) == Some(row.step)
                && safe_integer(&clock["sim_time_ms"]) == Some(row.sim_ms)
                && safe_integer(&clock["game_tick"]) == Some(tick.tick)
                && safe_integer(&clock["world_sim_time_ms"]) == Some(tick.world_ms)
                && clock["received_at"] == self.received_at
                && p["source"]["source_id"] == src.source_id
                && p["source"]["source_boot_id"] == src.source_boot_id
                && safe_integer(&p["source"]["source_seq"]) == src.source_seq,
            Error::Binding,
        )?;
        require(
            safe_integer(&p["not_before_game_tick"]) == Some(self.not_before)
                && safe_integer(&p["expires_game_tick"]) == Some(self.expires)
                && safe_integer(&p["command_ttl_ms"]) == Some(self.ttl_ms)
                && safe_integer(&p["lease_duration_ms"]) == Some(300)
                && p["command"]["type"] == "consume"
                && p["command"]["item_ref"] == f.item
                && safe_integer(&p["command"]["quantity"]) == Some(1)
                && p["retry_policy"] == "reconcile_before_retry",
            Error::Precondition,
        )?;
        let deps = p["preconditions"].as_array().ok_or(Error::Precondition)?;
        let expected = [
            ("body", &b.body, f.body_revision),
            ("inventory", &f.inventory, f.inventory_revision),
            ("goal", &a.goal_ref, f.goal_revision),
        ];
        require(
            deps.len() == 3
                && expected.into_iter().all(|(kind, id, revision)| {
                    deps.iter().any(|d| {
                        d["resource_type"] == kind
                            && d["resource_id"] == *id
                            && safe_integer(&d["revision"]) == Some(revision)
                    })
                }),
            Error::Precondition,
        )?;
        local(&self.plan.press, self.marker_value(false))?;
        local(&self.plan.release, self.marker_value(true))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Anchor,
    Outbox,
    Core,
    Control,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Selected,
    Committed,
    Accepted,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    NotExecuted,
    Unknown,
}

/// A typed independent index plus the original bytes. This synthetic profile
/// carries one already applied input through all later versions, without
/// applying that input again.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub binding: Binding,
    pub operation: Operation,
    pub model: String,
    pub config_digest: String,
    pub selected_ns: u64,
    pub input_sha256: String,
    pub applied_revision: u64,
    pub id: String,
    pub parent: Option<Head>,
    pub revision: u64,
    pub step: u64,
    pub sim_ms: u64,
    pub committed_ns: Option<u64>,
    pub kind: Kind,
    pub status: Status,
    pub state: Vec<u8>,
    pub outbox: Option<Plan>,
}

impl Row {
    pub fn state_value(&self) -> Value {
        json!({"binding":self.binding.value(), "operation":self.operation.value(),
            "revision": self.revision,"step":self.step,"sim_ms": self.sim_ms,
            "model":self.model,"config":self.config_digest,
            "input":self.input_sha256,"applied_revision":self.applied_revision,
            "status":format!("{:?}",self.status)})
    }
    pub fn record_value(&self) -> Value {
        json!({"id":self.id,"revision":self.revision,"kind":format!("{:?}",self.kind),
            "parent":self.parent.as_ref().map(|h| (&h.id,h.revision,&h.digest)),
            "selected_ns":self.selected_ns.to_string(),
            "committed_ns":self.committed_ns.map(|v|v.to_string()),
            "state":sha256(&self.state),"outbox":self.outbox.as_ref().map(|p|
                json!({"message":self.operation.message_id,"intent":sha256(&p.intent),
                    "press":sha256(&p.press),"release":sha256(&p.release)}))})
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    pub head: Head,
    pub row: Row,
    pub original: Vec<u8>,
}

impl Stored {
    fn verify(&self, s: &Selection, now: u64) -> Check {
        let r = &self.row;
        require(
            self.head.digest == sha256(&self.original) && r.input_sha256 == sha256(&s.input),
            Error::Digest,
        )?;
        require(
            valid_id(&r.id)
                && r.id == self.head.id
                && self.head.revision == r.revision
                && r.revision <= MAX
                && r.committed_ns.is_some_and(|t| t <= now)
                && r.sim_ms <= MAX
                && r.step.checked_mul(100) == Some(r.sim_ms),
            Error::Head,
        )?;
        require(
            r.binding == s.binding
                && r.operation == s.operation
                && r.model == s.model
                && r.config_digest == s.config_digest
                && r.selected_ns == s.chosen_ns
                && r.applied_revision == s.base.revision,
            Error::Binding,
        )?;
        require(
            r.outbox.as_ref() == (r.kind == Kind::Outbox).then_some(&s.plan),
            Error::Plan,
        )?;
        local(&r.state, r.state_value())?;
        local(&self.original, r.record_value())
    }
}

/// Classification against the original at the start of this call. A valid
/// successor may become a normal commit or evidence of a stop, never both.
#[derive(Clone, Copy)]
pub(super) enum CheckedRead<'a> {
    Missing,
    Same(&'a Stored),
    Next(&'a Stored),
    Invalid(Error),
}

impl<'a> CheckedRead<'a> {
    pub(super) fn stop_evidence(self) -> Option<&'a Stored> {
        let Self::Next(read) = self else {
            return None;
        };
        // Earlier stages of the operation cannot be reintroduced after start.
        match (read.row.kind, read.row.status) {
            (
                Kind::Core | Kind::Control,
                Status::Running
                | Status::Unknown
                | Status::Cancelled
                | Status::Failed
                | Status::Succeeded
                | Status::NotExecuted,
            ) => Some(read),
            _ => None,
        }
    }
}

impl Gateway {
    fn evidence_head(&self) -> &Stored {
        self.stop_history.last().unwrap_or_else(|| self.head())
    }

    /// Lineage and time are required even for a terminal fact that can never
    /// serve as a renewal basis.
    fn verify_successor(&self, read: &Stored) -> Check {
        read.verify(&self.selection, self.now)?;
        let r = &read.row;
        let previous = self.evidence_head();
        require(
            r.parent.as_ref() == Some(&previous.head)
                && r.revision == previous.row.revision + 1
                && self
                    .commits
                    .iter()
                    .chain(&self.stop_history)
                    .all(|old| old.head.id != r.id)
                && r.committed_ns >= previous.row.committed_ns
                && r.committed_ns >= Some(self.head_read_ns),
            Error::Head,
        )?;
        require(
            r.step == previous.row.step + u64::from(r.kind != Kind::Control),
            Error::Progress,
        )
    }

    pub(super) fn check_read<'a>(&mut self, read: Option<&'a Stored>) -> CheckedRead<'a> {
        let Some(read) = read else {
            return CheckedRead::Missing;
        };
        if read == self.evidence_head() {
            // Even a repeated Commit confirms this exact original as latest.
            self.head_read_ns = self.now;
            return CheckedRead::Same(read);
        }
        match self.verify_successor(read) {
            Ok(()) => CheckedRead::Next(read),
            Err(e) => CheckedRead::Invalid(e),
        }
    }

    pub(super) fn commit(&mut self, checked: CheckedRead<'_>) -> Check {
        let read = match checked {
            CheckedRead::Next(read) => read,
            CheckedRead::Invalid(e) => return Err(e),
            CheckedRead::Same(_) | CheckedRead::Missing => return Err(Error::Head),
        };
        let r = &read.row;
        let expected = match self.phase {
            Phase::Selected if self.commits.len() == 1 && r.kind == Kind::Outbox => {
                Status::Committed
            }
            Phase::Accepted if matches!(r.kind, Kind::Core | Kind::Control) => Status::Accepted,
            Phase::Running if matches!(r.kind, Kind::Core | Kind::Control) => Status::Running,
            _ => return Err(Error::Progress),
        };
        require(r.status == expected, Error::Progress)?;
        self.commits.push(read.clone());
        self.head_read_ns = self.now;
        Ok(())
    }
}
