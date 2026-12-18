//! 選択時の独立した索引と保存原文。時刻条件以外の実行資格を与えない。
use super::{Cut, Forecast, Issuer, Reading, Rejection, SAFE, Sample, Scope, clock::MS};
use crate::valid_id;
use emo_contracts::{ContractError, Contracts, MAX_ENVELOPE_BYTES, safe_integer, sha256};
use prost::Message;

pub const INTENT: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/ActionIntent";

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub scope: Scope,
    pub at: Reading,
    pub cut: Cut,
    pub record_id: String,
    pub action_id: String,
    pub step_id: String,
    pub parent_intent_id: String,
    pub goal_ref: Option<String>,
    pub source_seq: u64,
    pub revision: u64,
    pub model: String,
    pub config_digest: String,
    pub world_sim_time_ms: u64,
    pub core_step: u64,
    pub sim_time_ms: u64,
    pub received_at: String,
    /// 保存された Envelope 原文全体の独立した索引。
    pub wire_sha256: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub sample: Sample,
    pub choice: Choice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadlines {
    pub not_before: u64,
    pub expires: u64,
    pub ttl_ms: u64,
    pub lease_ms: u64,
    pub ttl_end_ns: u64,
    pub tick_end_ns: u64,
    pub horizon_ns: u64,
    pub other_ns: Option<u64>,
    pub bound_ns: u64,
}

pub struct Request<'a> {
    pub issuer: &'a Issuer,
    pub scope: &'a Scope,
    pub bytes: &'a [u8],
}

pub(super) struct Original {
    pub bytes: Vec<u8>,
    pub terms: Deadlines,
}

impl Choice {
    pub(super) fn verify(
        &self,
        sample: &Sample,
        reading: Reading,
        step_ns: u64,
    ) -> Result<(), Rejection> {
        if self.scope != sample.scope
            || self.at != reading
            || self.cut != sample.cut
            || ![
                &self.record_id,
                &self.action_id,
                &self.step_id,
                &self.parent_intent_id,
                &self.model,
            ]
            .iter()
            .all(|id| valid_id(id))
            || self.goal_ref.as_ref().is_some_and(|id| !valid_id(id))
            || self.source_seq > SAFE
            || self.revision > SAFE
            || self.received_at.len() > 30
            || self.wire_sha256.len() != 71
            || self.config_digest.len() != 71
        {
            return Err(Rejection::Choice);
        }
        let world_ms = sample
            .periodic
            .game_time
            .checked_mul(step_ns / MS)
            .ok_or(Rejection::Overflow)?;
        let sim_ms = self.core_step.checked_mul(100).ok_or(Rejection::Overflow)?;
        if self.world_sim_time_ms != world_ms || self.sim_time_ms != sim_ms || sim_ms > SAFE {
            return Err(Rejection::Clock);
        }
        Ok(())
    }
}

impl Selection {
    pub(super) fn original(
        &self,
        contracts: &Contracts,
        bytes: &[u8],
        forecast: &Forecast,
    ) -> Result<Original, Rejection> {
        if bytes.len() > MAX_ENVELOPE_BYTES {
            return Err(Rejection::Size);
        }
        let a = &self.choice;
        if sha256(bytes) != a.wire_sha256 {
            return Err(Rejection::Digest);
        }
        let (envelope, p) = contracts
            .decode_envelope(INTENT, bytes)
            .map_err(|e| match e {
                ContractError::PayloadDigest | ContractError::SchemaDigest => Rejection::Digest,
                ContractError::TooLarge => Rejection::Size,
                _ => Rejection::Envelope,
            })?;
        // prost が読み捨てる未知欄や重複欄、等価な別 wire も局所では許容しない。
        if envelope.encode_to_vec() != bytes {
            return Err(Rejection::Wire);
        }
        let s = &self.sample.scope;
        let state = &p["state"];
        let identity = &p["identity"];
        let source = &p["source"];
        if p["record_id"] != a.record_id
            || p["action_id"] != a.action_id
            || p["step_id"] != a.step_id
            || p["parent_intent_id"] != a.parent_intent_id
            || p["goal_ref"].as_str() != a.goal_ref.as_deref()
            || identity["agent_id"] != s.agent.agent_id
            || identity["branch_id"] != s.agent.branch_id
            || identity["run_id"] != s.run
            || source["source_id"] != s.coordinator.id
            || source["source_boot_id"] != s.coordinator.boot
            || safe_integer(&source["source_seq"]) != Some(a.source_seq)
            || state["agent_id"] != s.agent.agent_id
            || state["branch_id"] != s.agent.branch_id
            || state["model_bundle_id"] != a.model
            || state["config_digest"] != a.config_digest
            || safe_integer(&state["state_revision"]) != Some(a.revision)
            || safe_integer(&state["writer_epoch"]) != s.fence.writer_epoch
            || safe_integer(&p["embodiment_epoch"]) != s.fence.embodiment_epoch
            || safe_integer(&p["goal_epoch"]) != s.fence.goal_epoch
        {
            return Err(Rejection::Binding);
        }
        let clock = &p["clock"];
        if clock["world_id"] != s.world.world_id
            || clock["world_boot_id"] != s.world.world_boot_id
            || safe_integer(&clock["world_epoch"]) != s.world.world_epoch
            || safe_integer(&clock["game_tick"]) != Some(self.sample.periodic.game_time)
            || safe_integer(&clock["world_sim_time_ms"]) != Some(a.world_sim_time_ms)
            || safe_integer(&clock["core_step"]) != Some(a.core_step)
            || safe_integer(&clock["sim_time_ms"]) != Some(a.sim_time_ms)
            || clock["received_at"] != a.received_at
        {
            return Err(Rejection::Clock);
        }
        let number = |field: &str| safe_integer(&p[field]).ok_or(Rejection::Terms);
        let not_before = number("not_before_game_tick")?;
        let expires = number("expires_game_tick")?;
        let ttl_ms = number("command_ttl_ms")?;
        let lease_ms = number("lease_duration_ms")?;
        if not_before >= expires || !(1..=4000).contains(&ttl_ms) || lease_ms != 300 {
            return Err(Rejection::Terms);
        }
        let ttl_end_ns = ttl_ms
            .checked_mul(MS)
            .and_then(|duration| self.sample.at.low_ns.checked_add(duration))
            .ok_or(Rejection::Overflow)?;
        let tick_end_ns = forecast
            .first_at_least(expires)
            .ok_or(Rejection::Overflow)?;
        let horizon_ns = forecast.horizon_ns();
        let terms = Deadlines {
            not_before,
            expires,
            ttl_ms,
            lease_ms,
            ttl_end_ns,
            tick_end_ns,
            horizon_ns,
            other_ns: None,
            bound_ns: ttl_end_ns.min(tick_end_ns).min(horizon_ns),
        };
        Ok(Original {
            bytes: bytes.to_vec(),
            terms,
        })
    }
}
