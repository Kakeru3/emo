//! Values, change sources and carriers in one login. No credits or post-use
//! inference: no enqueue boundary exists in this profile.
use super::*;
use crate::hud::{Hud, Stack as HudStack};
use decoded::{APPLE, COMPONENTS, Metadata, Packet, Pose, Powers, Stack};
use subject::Current;

#[derive(Clone, Copy, Serialize)]
struct Observed<T> {
    first: u64,
    changed: u64,
    carrier: u64,
    value: T,
}

impl<T: Copy + PartialEq> Observed<T> {
    fn new(seq: u64, value: T) -> Self {
        Self {
            first: seq,
            changed: seq,
            carrier: seq,
            value,
        }
    }

    fn put(&mut self, seq: u64, value: T) -> bool {
        self.carrier = seq;
        if self.value == value {
            return false;
        }
        self.value = value;
        self.changed = seq;
        true
    }
}

fn observe<T: Copy + PartialEq>(field: &mut Option<Observed<T>>, seq: u64, value: T) -> bool {
    field
        .get_or_insert_with(|| Observed::new(seq, value))
        .put(seq, value)
}

fn need<T: Copy>(v: Option<T>) -> Result<T> {
    v.ok_or_else(|| eyre!("incomplete own observation"))
}

#[derive(Default, Serialize)]
pub(super) struct Body {
    food: Option<Observed<u32>>,
    saturation: Option<Observed<u32>>,
    hp: Option<Observed<u32>>,
    metadata_hp: Option<Observed<u32>>,
    flags: Option<Observed<u8>>,
    health_hud: Option<(u64, f32, u32, f32)>,
    pose: Option<Observed<Pose>>,
    powers: Option<Observed<Powers>>,
    permission: Option<Observed<u8>>,
    main_slot: Option<Observed<u8>>,
    slots: Vec<Observed<Stack>>,
    full: Option<u64>,
    ui_state: Option<u32>,
    body_revision: u64,
    inventory_revision: u64,
}

fn check_hp(bits: u32) -> Result<f32> {
    let hp = f32::from_bits(bits);
    ensure!(hp > 0.0 && hp <= 20.0, "dead or invalid health");
    Ok(hp)
}

impl Body {
    fn menu(&mut self, menu: i32, state: u32, changed: bool) -> Result<()> {
        ensure!(menu == 0 && state <= 32767, "not player menu or UI counter");
        if let Some(old) = self.ui_state {
            // Narrow window: no gaps, rollover or conflicting same-version images.
            ensure!(
                state == old + 1 || (old == state && !changed),
                "UI sequence"
            );
        }
        self.ui_state = Some(state);
        self.inventory_revision = self.inventory_revision.max(1) + u64::from(changed);
        Ok(())
    }

    fn data(&mut self, seq: u64, items: &[Metadata]) -> Result<bool> {
        ensure!(!items.is_empty(), "empty metadata");
        let mut changed = false;
        for item in items {
            match *item {
                Metadata::Byte8(flags) => {
                    ensure!(
                        flags == 0 && self.flags.is_none_or(|v| v.carrier != seq),
                        "item use, competing motion or duplicate flags"
                    );
                    observe(&mut self.flags, seq, flags);
                }
                Metadata::Float9(bits) => {
                    check_hp(bits)?;
                    ensure!(
                        self.metadata_hp.is_none_or(|v| v.carrier != seq),
                        "duplicate metadata health"
                    );
                    observe(&mut self.metadata_hp, seq, bits);
                    changed |= observe(&mut self.hp, seq, bits);
                }
            }
        }
        Ok(changed)
    }

    pub(super) fn accept(&mut self, seq: u64, packet: &Packet, own: i32) -> Result<()> {
        let mut changed = false;
        match packet {
            Packet::Login { .. } => self.body_revision = 1,
            Packet::PlayerPosition { absolute, .. } => {
                ensure!(
                    absolute.pos.iter().all(|v| v.is_finite())
                        && absolute.look.iter().all(|v| v.is_finite())
                        && (-90.0..=90.0).contains(&absolute.look[1]),
                    "position or look"
                );
                changed = observe(&mut self.pose, seq, *absolute);
            }
            Packet::PlayerAbilities(p) => {
                ensure!(p.ordinary(), "non-ordinary player ability");
                observe(&mut self.powers, seq, *p);
            }
            Packet::EntityEvent { entity, id } => {
                ensure!(
                    *entity == own && *id == 24,
                    "permission, use or other event"
                );
                observe(&mut self.permission, seq, *id - 24);
            }
            Packet::SetEntityData { entity, items } => {
                ensure!(*entity == own, "metadata is for another player");
                changed = self.data(seq, items)?;
            }
            Packet::SetHealth {
                hp_bits,
                food,
                saturation_bits,
            } => {
                let hp = check_hp(*hp_bits)?;
                let saturation = f32::from_bits(*saturation_bits);
                ensure!(
                    *food <= 20 && (0.0..=20.0).contains(&saturation),
                    "unusable food or saturation"
                );
                changed |= observe(&mut self.food, seq, *food);
                changed |= observe(&mut self.hp, seq, *hp_bits);
                changed |= observe(&mut self.saturation, seq, *saturation_bits);
                self.health_hud = Some((seq, hp, *food, saturation));
            }
            Packet::SetHeldSlot(slot) => {
                ensure!(*slot < 9, "not a hotbar position");
                if observe(&mut self.main_slot, seq, 36 + u8::try_from(*slot)?) {
                    self.inventory_revision = self.inventory_revision.max(1) + 1;
                }
            }
            Packet::ContainerSetContent {
                menu,
                state,
                items,
                pointer,
            } => {
                ensure!(
                    items.len() == 46 && *pointer == Stack::Empty,
                    "need complete inventory and empty pointer"
                );
                let mut delta = false;
                for (i, item) in items.iter().enumerate() {
                    item.validate()?;
                    if let Some(previous) = self.slots.get_mut(i) {
                        delta |= previous.put(seq, *item);
                    } else {
                        self.slots.push(Observed::new(seq, *item));
                    }
                }
                self.menu(*menu, *state, delta)?;
                self.full = Some(seq);
            }
            Packet::ContainerSetSlot {
                menu,
                state,
                slot,
                item,
            } => {
                item.validate()?;
                let field = self
                    .slots
                    .get_mut(usize::from(*slot))
                    .ok_or_else(|| eyre!("slot before full image or outside player menu"))?;
                let delta = field.put(seq, *item);
                self.menu(*menu, *state, delta)?;
            }
            Packet::KeepAlive(id) => {
                decimal(id)?;
            }
            Packet::SetTime { .. } | Packet::TickingState { .. } | Packet::TickingStep(_) => (),
        }
        self.body_revision += u64::from(changed);
        Ok(())
    }

    pub(super) fn revisions(&self) -> (u64, u64) {
        (self.body_revision, self.inventory_revision)
    }

    fn stack(&self, slot: u8) -> Result<HudStack> {
        let field = self
            .slots
            .get(usize::from(slot))
            .ok_or_else(|| eyre!("missing player slot"))?;
        Ok(HudStack {
            slot,
            kind: (field.value != Stack::Empty).then(|| APPLE.to_owned()),
            count: i32::from(field.value.count()),
            vanilla_patch: true,
            packet: field.carrier,
        })
    }

    pub(super) fn facts(&self, cfg: &Value) -> Result<Value> {
        let slot = need(self.main_slot)?.value;
        let main = self.stack(slot)?;
        ensure!(
            self.slots.len() == 46
                && self
                    .slots
                    .iter()
                    .enumerate()
                    .all(|(i, s)| i == usize::from(slot) || s.value == Stack::Empty),
            "occupied unselected slot"
        );
        Ok(json!({
            "body":[self.body_revision,true,true,true,need(self.food)?.value],
            "inventory":[cfg["inventory"],cfg["binding"]["agent"],self.inventory_revision,
                slot,true,main.kind.as_deref().unwrap_or(""),main.vanilla_patch,main.count,true],
            "goal":[cfg["goal"],cfg["goal_revision"],true]
        }))
    }

    pub(super) fn hud(&self, a: &Current, login: u64, high: u64, ns: u64) -> Result<Hud> {
        let food = need(self.food)?;
        let hp = need(self.hp)?;
        let slot = need(self.main_slot)?.value;
        ensure!(
            need(self.flags)?.value == 0
                && need(self.pose)?.value == a.pose
                && need(self.permission)?.value == a.permission
                && need(self.powers)?.value == a.powers
                && need(self.metadata_hp)?.value == hp.value
                && a.hp_bits == hp.value
                && a.food == food.value
                && a.saturation_bits == need(self.saturation)?.value
                && a.hotbar < 9
                && slot == a.hotbar + 36
                && need(self.ui_state)? == a.state
                && self
                    .slots
                    .iter()
                    .map(|s| s.value)
                    .eq(a.slots.iter().copied()),
            "ECS and own receipts disagree"
        );
        Ok(Hud {
            transfer: None,
            session: a.status.connection.clone(),
            actor: a.account.clone(),
            world: Some(a.dimension.clone()),
            entity: Some(a.entity),
            login: Some(login),
            generation: a.status.generation,
            normal: true,
            known_death: a.dead,
            survival: a.survival,
            stamp_ms: ns / 1_000_000,
            watermark: high,
            hp: Some((hp.carrier, check_hp(hp.value)?)),
            hud: Some(need(self.health_hud)?),
            food_changed: Some(food.changed),
            sky: Some(a.miss),
            reach: Some(a.reach),
            inventory: Some(need(self.full)?),
            own_menu: true,
            main: Some(self.stack(slot)?),
            offhand: Some(self.stack(45)?),
            hands_match_ecs: true,
            ordinary_use_signals: Vec::new(),
        })
    }

    fn inventory(&self, cfg: &Value) -> Value {
        let component = digest(COMPONENTS);
        let slots: Vec<_> = self.slots.iter().enumerate().map(|(index,v)| {
            let occupied = v.value != Stack::Empty;
            json!({"slot_id":format!("slot.{index}"),"quantity":v.value.count(),
                "item_ref":occupied.then_some(APPLE),"component_digest":occupied.then_some(&component)})
        }).collect();
        json!({"inventory_id":cfg["inventory"],"owner_ref":cfg["binding"]["agent"],
            "revision":self.inventory_revision,"visibility":"own_body","observed_complete":true,
            "slot_layout_id":"java.777.player_menu","slots":slots})
    }

    pub(super) fn originals(
        &self,
        cfg: &Value,
        at: &Sample,
        g: u64,
        source_seq: u64,
    ) -> Result<(Value, Value)> {
        let b = &cfg["binding"];
        let world = &b["world"];
        let own = &cfg["own"];
        let policy = digest(b"java777.points20.v1|own_body|java.777.player_menu|no_enumeration");
        let inventory = self.inventory(cfg);
        let record = |kind: &str, id: &Value, seq: u64| {
            json!({"schema_version":2,"kind":kind,"record_id":id,
                "identity":{"agent_id":b["agent"],"branch_id":b["branch"],"run_id":b["run"]},
                "source":{"source_id":own[0],"source_boot_id":own[1],"source_seq":seq},
                "clock":{"world_id":world[0],"world_epoch":world[1],"world_boot_id":world[2],
                    "game_tick":g,"world_sim_time_ms":g*50,"core_step":0,"sim_time_ms":0,
                    "received_at":at.utc},
                "perception_policy_digest":policy})
        };
        let mut f = record("perception_frame", &cfg["f"], source_seq);
        let mut u = record("inventory_snapshot", &cfg["u"], source_seq + 1);
        let [x, y, z] = need(self.pose)?.value.pos;
        let a = &at.subject;
        f["sensor_sequence"] = json!(source_seq);
        f["body"] = json!({
            "health_fraction":f64::from(check_hp(need(self.hp)?.value)?)/20.0,
            "nutrition_fraction":f64::from(need(self.food)?.value)/20.0,
            "satiety_fraction":null,"air_fraction":null,
            "alive":!a.dead,"grounded":a.grounded,"hurt_recently":a.status.hurt_recently,
            "position":{"dimension":a.dimension,"x":x,"y":y,"z":z},
            "normalization_profile_id":"java777.points20.v1"
        });
        for name in ["entities", "visible_cells", "audible_event_refs"] {
            f[name] = json!([]);
        }
        f["own_inventory"] = inventory.clone();
        u["inventory"] = inventory;
        Ok((f, u))
    }
}
