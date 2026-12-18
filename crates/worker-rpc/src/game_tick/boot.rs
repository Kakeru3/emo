//! 一つの合成通常起動の登録。識別子の真正性と統制の継続はホストが担う。
use super::{Error, Forecast, Loss, Precision, Reading, Rejection, SAFE, Session, clock::TICK};
use crate::{
    valid_id,
    wire::{AgentScope, EpochFence, WorldBinding},
};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub revision: String,
    pub source_tree: String,
    pub lock: String,
    pub executable: String,
    pub input_config: String,
    pub effective_config: String,
    pub client_revision: String,
    pub client_lock: String,
    pub java_version: String,
    pub protocol: u32,
    pub rate_bits: u32,
    pub step_ns: u64,
    pub frozen: bool,
    pub steps: u32,
    pub sprint: bool,
    pub initial_count: u32,
    pub initial_age: u64,
    pub initial_world_ms: u64,
    pub fresh_world: bool,
}

impl Profile {
    /// D-T05ad-01 §8。tree は全原本の SHA-256。設定補完後は Java port を正規化。
    pub fn fixed() -> Self {
        Self {
            revision: "78a398a077bf4dbc74e42f718a9b042478a47a65".into(),
            source_tree: "66ca4fe68d7c3a4b7312e6cc9d390effed40bf807af796322708244a109b3659".into(),
            lock: "c50048d5c2edea960eedc89bc205b82be24cde4477b1191bc257914e9cd1aef4".into(),
            executable: "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9".into(),
            input_config: "8c12f6808ff80b23c44db857c61f63ccd58cf816b7ae24c2d407f9302c668baf".into(),
            effective_config: "b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e"
                .into(),
            client_revision: "d9735f79bb9837503eb4e72af2090d8c1ed2aee7".into(),
            client_lock: "6aec4c6ab16e7243da337c1f2685c664dc235ce04b3d1300710f13d6f89949a9".into(),
            java_version: "26.3".into(),
            protocol: 777,
            rate_bits: 20_f32.to_bits(),
            step_ns: TICK,
            frozen: false,
            steps: 0,
            sprint: false,
            initial_count: 0,
            initial_age: 0,
            initial_world_ms: 0,
            fresh_world: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockSource {
    Monotonic,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Domain {
    pub host: String,
    pub os_boot: String,
    pub time_namespace: String,
    pub clock: ClockSource,
    pub precision: Precision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub id: String,
    pub boot: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scope {
    pub domain: Domain,
    pub pid: u32,
    /// OS が報告した開始識別子。経過時間の起点には使わない。
    pub process_start: u64,
    pub world: WorldBinding,
    pub agent: AgentScope,
    pub run: String,
    pub fence: EpochFence,
    pub body: String,
    pub gateway_boot: String,
    pub receiver: String,
    pub connection: String,
    pub login: String,
    pub entity: i32,
    pub ecs_generation: u64,
    pub own: Source,
    pub coordinator: Source,
}

impl Scope {
    fn valid(&self) -> bool {
        let d = &self.domain;
        d.clock == ClockSource::Monotonic
            && self.pid != 0
            && self.process_start != 0
            && self.own != self.coordinator
            && [
                self.world.world_epoch,
                self.fence.writer_epoch,
                self.fence.embodiment_epoch,
                self.fence.goal_epoch,
            ]
            .into_iter()
            .all(|n| n.is_some_and(|v| v <= SAFE))
            && [
                &d.host,
                &d.os_boot,
                &d.time_namespace,
                &self.world.world_id,
                &self.world.world_boot_id,
                &self.agent.agent_id,
                &self.agent.branch_id,
                &self.run,
                &self.body,
                &self.gateway_boot,
                &self.receiver,
                &self.connection,
                &self.login,
                &self.own.id,
                &self.own.boot,
                &self.coordinator.id,
                &self.coordinator.boot,
            ]
            .iter()
            .all(|s| valid_id(s))
    }
}

/// Closed の値は区分ごとの起動前からの統制記録を識別する局所 ID。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proof {
    Missing,
    Unverified,
    Changed,
    Closed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    DedicatedTicker,
    UniqueOverworld,
    ConfigAndWorkingDirectory,
    RateAndAgeWriters,
    ManagementAndPeers,
    ConsoleAndCommands,
    PluginsAndReload,
    PacksAndScheduledFunctions,
    GameTestsAndEmbeddedCalls,
    ClockAndBinary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controls {
    pub ticker: Proof,
    pub overworld: Proof,
    pub configuration: Proof,
    pub writers: Proof,
    pub management: Proof,
    pub commands: Proof,
    pub plugins: Proof,
    pub packs: Proof,
    pub tests: Proof,
    pub timing: Proof,
}

impl Controls {
    fn entries(&self) -> [(Control, &Proof); 10] {
        use Control::*;
        [
            (DedicatedTicker, &self.ticker),
            (UniqueOverworld, &self.overworld),
            (ConfigAndWorkingDirectory, &self.configuration),
            (RateAndAgeWriters, &self.writers),
            (ManagementAndPeers, &self.management),
            (ConsoleAndCommands, &self.commands),
            (PluginsAndReload, &self.plugins),
            (PacksAndScheduledFunctions, &self.packs),
            (GameTestsAndEmbeddedCalls, &self.tests),
            (ClockAndBinary, &self.timing),
        ]
    }

    fn verify(&self, actual: &Self) -> Result<(), Loss> {
        let mut seen = std::collections::HashSet::new();
        for ((kind, expected), (_, got)) in self.entries().into_iter().zip(actual.entries()) {
            match got {
                Proof::Missing => return Err(Loss::Missing(kind)),
                Proof::Unverified => return Err(Loss::Unverified(kind)),
                Proof::Closed(id) if !valid_id(id) || !seen.insert(id) => {
                    return Err(Loss::Unverified(kind));
                }
                Proof::Closed(_) if expected == got => (),
                _ => return Err(Loss::Changed(kind)),
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub expected: Scope,
    pub controls: Controls,
    pub profile: Profile,
    pub before_spawn: Reading,
    /// 同じ単調領域で独立に拘束した保証終端の下端。
    pub guarantee_ns: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub actual: Scope,
    pub controls: Controls,
    pub profile: Profile,
}

impl Plan {
    pub(super) fn verify(&self, actual: &Launch) -> Result<(), Loss> {
        if self.expected != actual.actual {
            return Err(Loss::Scope);
        }
        if self.profile != actual.profile {
            return Err(Loss::Profile);
        }
        self.controls.verify(&actual.controls)
    }
}

// 各ハンドルは一つの登録でだけ発行。公開名からの再構成や別登録との合流を防ぐ。
pub struct Monitor(pub(super) Rc<()>);
pub struct Receiver(pub(super) Rc<()>);
pub struct Issuer(pub(super) Rc<()>);

pub struct Registration {
    plan: Plan,
    forecast: Forecast,
    id: Rc<()>,
}

impl Registration {
    pub fn prepare(plan: Plan) -> Result<(Self, Monitor, Receiver, Issuer), Loss> {
        if plan.profile != Profile::fixed() {
            return Err(Loss::Profile);
        }
        if !plan.expected.valid() {
            return Err(Loss::Scope);
        }
        plan.controls.verify(&plan.controls)?;
        let first = plan.before_spawn.range(plan.expected.domain.precision)?;
        let forecast = Forecast::new(first, plan.guarantee_ns, plan.profile.step_ns)?;
        let id = Rc::new(());
        Ok((
            Self {
                plan,
                forecast,
                id: id.clone(),
            },
            Monitor(id.clone()),
            Receiver(id.clone()),
            Issuer(id),
        ))
    }

    pub fn activate(self, host: &Monitor, launch: &Launch) -> Result<Session, Error> {
        if !Rc::ptr_eq(&self.id, &host.0) {
            return Err(Error::Rejected(Rejection::Origin));
        }
        self.plan.verify(launch).map_err(Error::Lost)?;
        Ok(Session {
            id: self.id,
            last_ns: self.forecast.start_ns(),
            forecast: self.forecast,
            plan: self.plan,
            stream: Default::default(),
            lost: None,
            selected: None,
            original: None,
            other_ns: None,
        })
    }
}
