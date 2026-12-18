//! Only the private gateway and its actuator share this protocol. No observer reply.
use azalea::{
    buf::{AzBuf, Ctx, UnsizedByteArray},
    core::{direction::Direction, position::BlockPos},
    protocol::packets::game::{
        ServerboundCustomPayload, ServerboundPlayerAction, ServerboundUseItem,
        s_interact::InteractionHand, s_player_action::Action,
    },
};
use emo_minecraft_probe::hud::{ACTOR, Hud, Stack};
use eyre::{Result, ensure, eyre};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Case {
    Prepare,
    Full,
    Interrupt,
    Use,
    Wait,
    Observe,
    Control,
}

impl Case {
    pub fn sends(self) -> bool {
        matches!(self, Self::Interrupt | Self::Use | Self::Control)
    }
    pub fn marked(self) -> bool {
        self.sends() && self != Self::Control
    }
    pub fn steps(self) -> usize {
        usize::from(self.sends()) + usize::from(self == Self::Interrupt)
    }
}

pub const VISITOR: &str = "HudVisitor";

pub fn uuid(name: &str) -> String {
    azalea::account::Account::offline(name).uuid().to_string()
}

pub fn food(r: &Reading) -> Option<u32> {
    let h = &r.hud;
    let login = h.login?;
    let change = h.food_changed?;
    let (p, hp, level, saturation) = h.hud?;
    (matches!(r.profile.as_str(), ACTOR | VISITOR)
        && h.actor == r.profile
        && !h.session.is_empty()
        && h.entity == Some(r.entity)
        && h.world.as_deref() == Some("minecraft:overworld")
        && login > 0
        && login < change
        && change <= p
        && p <= h.watermark
        && h.generation == 1
        && h.normal
        && !h.known_death
        && hp.is_finite()
        && hp > 0.
        && level <= 20
        && (0.0..=20.).contains(&saturation)
        && h.hp.is_some_and(|(seq, value)| {
            p <= seq
                && seq <= h.watermark
                && value.is_finite()
                && value > 0.
                && (seq != p || value == hp)
        }))
    .then_some(level)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    pub hud: Hud,
    pub profile: String,
    pub uuid: String,
    pub entity_uuid: String,
    pub entity: i32,
    pub ecs: u64,
    pub position: [f64; 3],
    pub ground: bool,
    pub angles: [f32; 2],
    pub permission: u8,
    pub powers: [bool; 4],
    pub selected: u8,
    pub slots: Option<Vec<Stack>>,
    pub ecs_slots: Vec<Stack>,
}

impl Reading {
    pub fn check_body(&self) -> Result<()> {
        let h = &self.hud;
        ensure!(
            matches!(self.profile.as_str(), ACTOR | VISITOR)
                && h.transfer.is_none()
                && self.profile == h.actor
                && self.uuid == uuid(&self.profile)
                && self.entity_uuid == self.uuid
                && Some(self.entity) == h.entity
                && h.world.as_deref() == Some("minecraft:overworld")
                && !h.session.is_empty()
                && h.login.is_some_and(|n| n > 0 && n <= h.watermark)
                && h.generation == 1
                && h.normal
                && h.survival
                && !h.known_death
                && self.permission == 0
                && self.powers == [false; 4]
                && self.ground
                && self.position == [if self.profile == VISITOR { 11.5 } else { 8.5 }, 200., 8.5],
            "wrong ordinary body"
        );
        Ok(())
    }
    pub fn check(&self, case: Case) -> Result<()> {
        self.check_body()?;
        if matches!(case, Case::Prepare | Case::Observe | Case::Wait) {
            return Ok(());
        }
        let h = &self.hud;
        ensure!(
            food(self).is_some_and(|n| (n == 20) == (case == Case::Full))
                && h.reach == Some([4.5, 3.0])
                && h.sky == Some(true)
                && h.own_menu
                && h.hands_match_ecs
                && h.inventory.is_some_and(|p| h.login.is_some_and(|l| l < p))
                && h.main.as_ref().is_some_and(|stack|
                    stack.kind.as_deref() == Some("minecraft:apple")
                    && (1..=64).contains(&stack.count))
                // LookDirection rounds movement to 0.15 degree steps. Keep
                // the actual floats in the packet and replay them exactly.
                && self.angles[0].abs() <= 0.076
                && (self.angles[1] + 85.).abs() <= 0.076
                && self.selected < 9,
            "ordinary eligibility"
        );
        let slots = self
            .slots
            .as_deref()
            .ok_or_else(|| eyre!("missing slots"))?;
        ensure!(
            slots.len() == 46
                && slots == self.ecs_slots
                && slots.get(36 + usize::from(self.selected)) == h.main.as_ref()
                && slots.get(45) == h.offhand.as_ref()
                && slots
                    .iter()
                    .enumerate()
                    .all(|(i, s)| usize::from(s.slot) == i
                        && s.vanilla_patch
                        && Some(s.packet) >= h.inventory
                        && s.packet <= h.watermark
                        && (i == 36 + usize::from(self.selected)
                            || (s.kind.is_none() && s.count == 0))),
            "incomplete own inventory"
        );
        Ok(())
    }
    pub fn follows(&self, before: &Self) -> Result<()> {
        self.check_body()?;
        ensure!(
            self.hud.same_body(&before.hud)
                && self.ecs == before.ecs
                && self.hud.stamp_ms >= before.hud.stamp_ms
                && self.hud.watermark >= before.hud.watermark,
            "body generation or chronology"
        );
        Ok(())
    }
}

/// Opaque IDs carry the scope and the hash of the actual two-ended socket and
/// process record. Internal Pumpkin IDs and evidence never travel to Azalea.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub case: Case,
    pub world: String,
    pub server_boot: String,
    pub branch: String,
    pub writer: i64,
    pub connection: String,
    pub nonce: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instruction {
    pub format: String,
    pub assignment: Assignment,
    pub operation: String,
    pub id: String,
    pub release: bool,
    pub release_after_ms: Option<u64>,
    pub expiry_ms: u64,
    pub pre: Reading,
}

impl Assignment {
    pub fn instructions(&self, pre: &Reading) -> Result<Vec<Instruction>> {
        pre.check(self.case)?;
        ensure!(
            self.writer == 1
                && self.connection.len() == 64
                && self.nonce.len() == 32
                && self
                    .nonce
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "invalid assignment"
        );
        let operation = format!("effects.{}", self.nonce);
        let expiry_ms = pre
            .hud
            .stamp_ms
            .checked_add(4000)
            .ok_or_else(|| eyre!("expiry overflow"))?;
        Ok((0..self.case.steps())
            .map(|step| Instruction {
                format: "private-use-writes.v1".into(),
                assignment: self.clone(),
                operation: operation.clone(),
                id: if step == 0 {
                    operation.clone()
                } else {
                    format!("{operation}.release")
                },
                release: step == 1,
                release_after_ms: (self.case == Case::Interrupt).then_some(380),
                expiry_ms,
                pre: pre.clone(),
            })
            .collect())
    }
}

impl Instruction {
    pub fn recheck(&self, at: &Reading) -> Result<()> {
        at.follows(&self.pre)?;
        at.check(self.assignment.case)?;
        ensure!(
            self.assignment.case.sends()
                && at.hud.stamp_ms < self.expiry_ms
                && food(at) == food(&self.pre)
                && at.selected == self.pre.selected
                && at.angles == self.pre.angles
                && at.slots == self.pre.slots,
            "changed or expired use"
        );
        Ok(())
    }
}

pub fn wire(p: &impl AzBuf) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    p.azalea_write(Ctx::default(), &mut b)?;
    Ok(b)
}

pub fn marker(nonce: &str, body: &[u8]) -> Result<ServerboundCustomPayload> {
    ensure!(nonce.len() == 32 && nonce.is_ascii(), "invalid nonce");
    let mut data = Vec::with_capacity(48);
    for i in (0..32).step_by(2) {
        data.push(u8::from_str_radix(&nonce[i..i + 2], 16)?);
    }
    data.extend(Sha256::digest(body));
    Ok(ServerboundCustomPayload {
        identifier: "emo:use".parse().map_err(|e: &'static str| eyre!(e))?,
        data: UnsizedByteArray(data),
    })
}

pub fn release() -> ServerboundPlayerAction {
    ServerboundPlayerAction {
        action: Action::ReleaseUseItem,
        pos: BlockPos::new(0, 0, 0),
        direction: Direction::Down,
        seq: 0,
    }
}

pub fn ordinary(seq: u32, [y_rot, x_rot]: [f32; 2]) -> ServerboundUseItem {
    ServerboundUseItem {
        hand: InteractionHand::MainHand,
        seq,
        x_rot,
        y_rot,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub ecs: u64,
    pub kind: String,
    pub body: Vec<u8>,
    pub stamp_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enqueue {
    pub id: String,
    pub admitted_ms: u64,
    pub until_ms: u64,
    pub at: Reading,
    pub e: u64,
    pub seq: u32,
    pub hand: String,
    pub events: Vec<Event>,
    pub finished_ms: u64,
}

impl Enqueue {
    pub fn check(&self, op: &Instruction) -> Result<()> {
        op.recheck(&self.at)?;
        ensure!(
            self.id == op.id
                && self.hand == "main"
                && self.e == self.at.hud.watermark
                && op.pre.hud.stamp_ms <= self.admitted_ms
                && self.admitted_ms <= self.at.hud.stamp_ms
                && self.finished_ms < self.until_ms.min(op.expiry_ms)
                && self.until_ms <= self.admitted_ms.saturating_add(600),
            "local permit or E"
        );
        let mut packets = Vec::new();
        if op.release {
            ensure!(
                self.seq == 0 && op.assignment.case == Case::Interrupt,
                "unauthorized release"
            );
            packets.push(("release", wire(&release())?));
        } else {
            let body = wire(&ordinary(self.seq, self.at.angles))?;
            if op.assignment.case.marked() {
                packets.push(("marker", wire(&marker(&op.assignment.nonce, &body)?)?));
            }
            packets.push(("use", body));
        }
        ensure!(self.events.len() == packets.len(), "local event count");
        let mut t = self.at.hud.stamp_ms;
        for (ev, (kind, body)) in self.events.iter().zip(packets) {
            ensure!(
                ev.ecs == self.at.ecs
                    && ev.kind == kind
                    && ev.body == body
                    && t <= ev.stamp_ms
                    && ev.stamp_ms <= self.finished_ms,
                "local send event"
            );
            t = ev.stamp_ms;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct End {
    pub post: Reading,
    pub events: Vec<Event>,
    pub trace: Vec<Rx>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rx {
    pub seq: u64,
    pub ms: u64,
    pub batch: u64,
    pub packet: RxPacket,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RxPacket {
    Login { entity: i32 },
    Health { hp: f32, food: u32, saturation: f32 },
    Metadata { hp: f32 },
    Content { state: u32, slots: Vec<Stack> },
    Slot { state: u32, stack: Stack },
    Held { slot: u8 },
    Invalid { reason: String },
    Respawn,
    Death,
    Disconnect,
    Gap,
}
