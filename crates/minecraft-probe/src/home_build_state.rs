//! Scoped normal-construction snapshots and first-person source lineage, owned by the researcher controller.
use super::*;
#[path = "home_build_custody.rs"]
pub(super) mod custody;
use persistence::{Commit, Message, Scope, Source, Store, Writer};
use serde_json::{Value, json};
pub(super) const RES: &str = "HomeResident";
pub(super) const PEER: &str = "HomePartner";
pub(super) const PLAN: &str = include_str!("../fixture/home-build-g03.md");
pub(super) const TARGETS: [[i32; 3]; 3] = [[7, 201, 7], [8, 201, 7], [9, 201, 7]];
pub(super) fn material(v: &Value, p: [i32; 3], kind: &str) -> bool {
    v["frame"]["visible_cells"].as_array().is_some_and(|items| {
        items.iter().any(|r| {
            r["position"] == json!(p)
                && r["material"] == kind
                && r["sample_hits"].as_u64().is_some_and(|h| h > 0)
        })
    })
}
pub(super) fn observation(
    v: &Value,
    actor: &str,
    branch: &str,
    world: &str,
) -> Result<(Vec<bool>, u64)> {
    let fr = &v["frame"];
    let inv = &fr["own_inventory"];
    ensure!(
        fr["latest_server_game_tick"].is_u64(),
        "missing server clock"
    );
    ensure!(
        v["scope"] == branch
            && v["world"] == world
            && v["actor"] == actor
            && v["uuid"].as_str().is_some_and(|u| u.len() == 36)
            && v["session"]
                .as_str()
                .is_some_and(|s| s.starts_with("azalea."))
            && fr["protocol"] == 777
            && fr["dimension"] == "minecraft:overworld"
            && fr["vision_restricted"] == false
            && fr["body"]["grounded"] == true
            && inv["owner_ref"] == actor
            && inv["observed_complete"] == true
            && inv["visibility"] == "own_body"
            && inv["slot_layout_id"] == "java.777.player_menu",
        "wrong owner, world or incomplete body"
    );
    let wm = fr["client_packet_seq"]
        .as_u64()
        .ok_or_else(|| eyre!("missing client cursor"))?;
    for p in [
        &v["login_packet"],
        &v["absolute_inventory_packet"],
        &fr["sight_source_packet_seq"],
        &inv["revision"],
    ] {
        ensure!(
            p.as_u64().is_some_and(|n| (1..=wm).contains(&n)),
            "unbound original observation"
        );
    }
    let slots = inv["slots"]
        .as_array()
        .ok_or_else(|| eyre!("missing slots"))?;
    ensure!(slots.len() == 46, "incomplete slot layout");
    let mut stone = 0;
    for (i, slot) in slots.iter().enumerate() {
        ensure!(
            slot["slot_id"] == format!("slot.{i}"),
            "ambiguous slot identity"
        );
        let count = slot["quantity"]
            .as_u64()
            .ok_or_else(|| eyre!("unknown stock"))?;
        if count > 0 {
            ensure!(
                slot["item_ref"] == "minecraft:stone" && (36..45).contains(&i) && count <= 64,
                "unexpected personal stock"
            );
            stone += count;
        }
    }
    let mut filled = Vec::new();
    for p in TARGETS {
        let done = material(v, p, "stone");
        ensure!(
            done || material(v, [p[0], 201, 8], "glowstone"),
            "panel or supporting surface unknown: {p:?}"
        );
        filled.push(done);
    }
    Ok((filled, stone))
}
pub(super) struct Life<'a> {
    pub db: Store,
    pub writer: Writer<'a>,
    pub state: Value,
    pub rev: i64,
}
impl<'a> Life<'a> {
    pub fn open(actor: &'static str, branch: &'a str, world: &str, restart: bool) -> Result<Self> {
        ensure!(
            branch.starts_with("g03-") && world.starts_with(branch),
            "invalid dedicated world scope"
        );
        let scope = Scope {
            agent_id: actor,
            branch_id: branch,
        };
        let mut db = Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
        let old = db.frame(scope, None)?;
        let (rev, data) = match old {
            None if !restart => (
                0,
                json!({"format":"g03.home.v4","actor":actor,"scope":branch,"world":world,"registration":PLAN,
              "goal":{"id":"home.section","purpose":"finish the north section of my shared home","targets":TARGETS},
              "observed_panels":null,"stone":null,"identity":null,"last_scene":null,"inputs":[],"pending":null}),
            ),
            Some(f) if restart => {
                let v: Value = serde_json::from_slice(&f.state)?;
                ensure!(
                    actor == RES
                        && v["format"] == "g03.home.v4"
                        && f.commit_id == "midpoint"
                        && v["pending"].is_null()
                        && v["actor"] == actor
                        && v["scope"] == branch
                        && v["world"] == world
                        && v["registration"] == PLAN
                        && v["goal"]["targets"] == json!(TARGETS)
                        && v["observed_panels"] == json!([true, true, false])
                        && v["stone"] == 1,
                    "not an exact committed unfinished home checkpoint"
                );
                (f.revision, v)
            }
            _ => {
                return Err(eyre!(
                    "scope already used or absent; cannot restart or reissue an unfinished operation"
                ));
            }
        };
        let writer = db.acquire(scope)?;
        ensure!(
            if restart {
                writer.epoch >= 2
            } else {
                writer.epoch == 1
            },
            "unexpected writer epoch"
        );
        let mut life = Self {
            db,
            writer,
            state: data,
            rev,
        };
        if !restart {
            life.commit("birth", &[], None)?;
        }
        Ok(life)
    }
    pub fn next_panel(&self) -> Result<[i32; 3]> {
        ensure!(
            self.state["pending"].is_null() && self.state["stone"].as_u64().is_some_and(|n| n > 0),
            "uncertain prior action or no remaining material"
        );
        let panels = self.state["observed_panels"]
            .as_array()
            .ok_or_else(|| eyre!("unknown panel observations"))?;
        ensure!(
            panels.len() == TARGETS.len() && panels.iter().all(Value::is_boolean),
            "missing observed panel"
        );
        let i = panels
            .iter()
            .position(|b| b == false)
            .ok_or_else(|| eyre!("goal already complete"))?;
        Ok(serde_json::from_value(
            self.state["goal"]["targets"][i].clone(),
        )?)
    }
    pub fn input(&mut self, id: &str, v: &Value) -> Result<()> {
        let raw = serde_json::to_vec(v)?;
        self.db.ingest(
            self.writer,
            id,
            Source {
                world_id: self.writer.scope.branch_id,
                world_epoch: 1,
                world_boot_id: self.state["world"].as_str().unwrap(),
                source_id: self.writer.scope.agent_id,
                source_boot_id: v["session"]
                    .as_str()
                    .ok_or_else(|| eyre!("missing original player session"))?,
                source_seq: i64::try_from(
                    v["frame"]["client_packet_seq"]
                        .as_u64()
                        .or_else(|| v["packet"].as_u64())
                        .ok_or_else(|| eyre!("missing source cursor"))?,
                )?,
            },
            &raw,
        )?;
        self.state["inputs"]
            .as_array_mut()
            .ok_or_else(|| eyre!("lost input index"))?
            .push(json!({"id":id,"digest":persistence::digest(&raw).iter().map(|b|format!("{b:02x}")).collect::<String>()}));
        Ok(())
    }
    pub fn commit(&mut self, id: &str, inputs: &[&str], intent: Option<&Value>) -> Result<()> {
        let raw = serde_json::to_vec(&self.state)?;
        let intent_raw = intent.map(serde_json::to_vec).transpose()?;
        let messages = match intent.zip(intent_raw.as_deref()) {
            Some((v, raw)) => vec![Message {
                id: v["id"].as_str().ok_or_else(|| eyre!("missing id"))?,
                payload: raw,
            }],
            None => vec![],
        };
        self.rev = self.db.commit(
            self.writer,
            Commit {
                id,
                expected_revision: self.rev,
                state: &raw,
                digest: persistence::digest(&raw),
                inputs,
                messages: &messages,
            },
        )?;
        Ok(())
    }
    pub fn observe(&mut self, tag: &str, v: &Value, count: usize, stock: u64) -> Result<()> {
        physical_sync(v, true)?;
        let (panels, stone) = observation(
            v,
            self.writer.scope.agent_id,
            self.writer.scope.branch_id,
            self.state["world"].as_str().unwrap(),
        )?;
        ensure!(
            panels == [count > 0, count > 1, count > 2] && stone == stock,
            "physical geometry/materials differ from expected step: {panels:?} {stone}"
        );
        if !self.state["identity"].is_null() {
            ensure!(
                self.state["identity"] == v["uuid"],
                "actor swapped across connection"
            );
        }
        if !self.state["last_scene"].is_null() {
            let prior = &self.state["last_scene"];
            ensure!(
                v["session"] != prior["session"]
                    && v["frame"]["latest_server_game_tick"].as_u64() > prior["game_tick"].as_u64(),
                "no new later ordinary login"
            );
        }
        self.state["identity"] = v["uuid"].clone();
        self.state["last_scene"] = json!({"source":tag,"session":v["session"],"game_tick":v["frame"]["latest_server_game_tick"]});
        self.state["observed_panels"] = json!(panels);
        self.state["stone"] = json!(stone);
        self.input(tag, v)?;
        Ok(())
    }
    pub fn settle(
        &mut self,
        tag: &str,
        action: &str,
        v: &Value,
        count: usize,
        stock: u64,
        claim: Value,
    ) -> Result<Value> {
        let pending = self.state["pending"].clone();
        ensure!(
            pending["id"] == action && pending["actor"] == self.writer.scope.agent_id,
            "wrong open operation"
        );
        self.observe(tag, v, count, stock)?;
        // The physical objective may advance on this new evidence. The old claim and its one-use ID survive.
        self.state["pending"] = Value::Null;
        self.state["last_reconciled"] = json!({"id":action,"fresh_source":tag,"goal_state_observed":true,"unique_causal_attribution":null});
        self.commit(tag, &[tag], None)?;
        let mut ledger = custody::connect()?;
        let evidence = json!({"observation":self.state["last_reconciled"],"claim":claim,"confirm_before":custody::stamp()?});
        self.db
            .confirm(self.writer, action, &serde_json::to_vec(&evidence)?)?;
        let after = custody::stamp()?;
        Ok(
            json!({"evidence":evidence,"recorded_us":custody::confirmed_us(&mut ledger,self.writer.scope,action)?,"confirm_after":after}),
        )
    }
}

pub(super) fn physical_sync(v: &Value, monitored: bool) -> Result<()> {
    let motion = &v["motion"];
    ensure!(
        (if monitored {
            v["connection_monitored"] == true
                && emo_minecraft_probe::construction_motion::covered(
                    motion,
                    &v["frame"]["client_packet_seq"],
                    &v["local_entity"],
                )
        } else {
            motion["profile"] == "protocol777.motion.v2"
        }) && motion["gaps"] == json!([])
            && motion["login"].as_array().is_some_and(|s| s.len() == 1)
            && motion["updates"].as_array().is_some_and(|s| s.len() == 1),
        "unexpected gap or extra body correction in construction session"
    );
    let p = &motion["updates"][0];
    let integer = |x: &Value| {
        x.as_u64()
            .ok_or_else(|| eyre!("missing motion cursor or clock"))
    };
    let login = &motion["login"][0];
    let cursor = integer(&p["seq"])?;
    let received = integer(&p["received_ms"])?;
    ensure!(
        p["kind"] == "player_position"
            && integer(&login["seq"])? == integer(&v["login_packet"])?
            && cursor > integer(&v["login_packet"])?
            && cursor <= integer(&v["frame"]["client_packet_seq"])?
            && received >= integer(&login["received_ms"])?
            && received <= integer(&v["stamp_ms"])?
            && ["x", "y", "z"].iter().all(|k| p["relative"][*k] == false),
        "initial body pose not absolute or out of interval"
    );
    for i in 0..3 {
        let raw = p["position"][i]
            .as_f64()
            .ok_or_else(|| eyre!("missing initial location"))?;
        let actual = v["frame"]["body"]["position"][i]
            .as_f64()
            .ok_or_else(|| eyre!("missing own current location"))?;
        ensure!(
            (raw - actual).abs() < 0.001,
            "stationary home account moved from its synchronized position"
        );
    }
    Ok(())
}

pub(super) fn audit(branch: &str, midpoint_only: bool) -> Result<Value> {
    ensure!(branch.starts_with("g03-"), "unregistered branch");
    let mut db = Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
    let mut ledger = custody::connect()?;
    let mut report = serde_json::Map::new();
    let mut scenes = std::collections::BTreeMap::new();
    let mut watched = Value::Null;
    let mut peer_enqueue = Value::Null;
    for actor in [RES, PEER] {
        let scope = Scope {
            agent_id: actor,
            branch_id: branch,
        };
        let ids: &[&str] = if actor == PEER {
            &["birth", "fit.left", "peer.checked"]
        } else if midpoint_only {
            &[
                "birth",
                "joint.before",
                "joint.watched",
                "fit.middle",
                "midpoint",
            ]
        } else {
            &[
                "birth",
                "joint.before",
                "joint.watched",
                "fit.middle",
                "midpoint",
                "resumed",
                "fit.right",
                "complete",
            ]
        };
        let head = db
            .frame(scope, None)?
            .ok_or_else(|| eyre!("missing physical home life"))?;
        ensure!(
            head.revision == ids.len() as i64,
            "unexpected or unfinished home journal: {actor} rev {}",
            head.revision
        );
        // Compare the committed generation itself, not the currently held
        // lease. An interrupted acquisition may leave a gap in generations.
        if actor == RES && !midpoint_only {
            ensure!(
                head.writer_epoch >= 2,
                "home continuation reused the initial writer generation"
            );
        }
        let mut old = Value::Null;
        let mut monitored = false;
        let mut format = Value::Null;
        let mut custody_records = serde_json::Map::new();
        let mut sources = Vec::new();
        let mut origin = Value::Null;
        let mut last = None;
        let mut acts = Vec::new();
        let mut packets = serde_json::Map::new();
        let mut seen_uuid = Value::Null;
        for (i, id) in ids.iter().enumerate() {
            let f = db
                .frame(scope, Some(i as i64 + 1))?
                .ok_or_else(|| eyre!("missing intermediate home revision"))?;
            ensure!(
                f.commit_id == *id
                    && f.writer_epoch
                        == if actor == RES && i >= 5 {
                            head.writer_epoch
                        } else {
                            1
                        },
                "inconsistent frame clock or phase"
            );
            let v: Value = serde_json::from_slice(&f.state)?;
            if i == 0 {
                ensure!(
                    v["identity"].is_null()
                        && v["last_scene"].is_null()
                        && v["pending"].is_null()
                        && v["observed_panels"].is_null()
                        && v["stone"].is_null(),
                    "unobserved home at birth"
                );
                format = v["format"].clone();
                monitored = match v["format"].as_str() {
                    Some("g03.home.v4" | "g03.home.v3") => true,
                    Some("g03.home.v2") => false,
                    _ => return Err(eyre!("unknown original motion evidence generation")),
                };
            }
            ensure!(
                v["format"] == format
                    && v["scope"] == branch
                    && v["actor"] == actor
                    && v["registration"] == PLAN
                    && v["goal"]
                        == json!({"id":"home.section","purpose":"finish the north section of my shared home","targets":TARGETS})
                    && (i == 0 || (old["world"] == v["world"] && old["goal"] == v["goal"])),
                "archive diverged in source scope/world/purpose"
            );
            if !matches!(*id, "peer.checked" | "midpoint" | "complete") {
                ensure!(
                    v.get("local_submission") == old.get("local_submission")
                        && v.get("last_reconciled") == old.get("last_reconciled"),
                    "submission or reconciliation changed without a fresh outcome"
                );
            }
            let action = id.starts_with("fit.");
            let record = match *id {
                "birth" => None,
                "resumed" => Some("restart.read".to_owned()),
                id if action => Some(format!("origin.{id}")),
                id => Some(id.to_owned()),
            };
            ensure!(
                f.inputs == record.iter().cloned().collect::<Vec<_>>()
                    && f.message_ids == if action { vec![id.to_string()] } else { vec![] },
                "incorrect source or intent linkage"
            );
            if let Some(record) = record {
                let raw = db
                    .input(scope, &record)?
                    .ok_or_else(|| eyre!("missing original home source {record}"))?;
                let input: Value = serde_json::from_slice(&raw)?;
                custody::source(&mut ledger, scope, &f, &record, &input, &v["world"])?;
                scenes.insert(
                    record.clone(),
                    custody::Scene::capture(&record, &input, &v)?,
                );
                let hash = persistence::digest(&raw)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                sources.push(json!({"id":record,"digest":hash}));
                if *id == "joint.watched" {
                    let mut unchanged = old.clone();
                    unchanged["inputs"] = json!(sources);
                    ensure!(v == unchanged, "watched change wrote unobserved home state");
                    watched = input.clone();
                    ensure!(
                        input["origin"] == origin
                            && input["scope"] == branch
                            && input["world"] == v["world"]
                            && input["source"] == "observed"
                            && input["kind"] == "watched_visible_face_change"
                            && input["before"] == json!([7, 201, 8])
                            && input["session"] == origin["session"]
                            && input["uuid"] == origin["uuid"]
                            && (if monitored {
                                input["connection_monitored"] == true
                                    && input["local_entity"] == origin["local_entity"]
                                    && emo_minecraft_probe::construction_motion::continuous(
                                        &origin["motion"],
                                        &input["motion"],
                                        &origin["frame"]["client_packet_seq"],
                                        &input["last_packet"],
                                        &input["local_entity"],
                                    )
                            } else {
                                input["motion"] == origin["motion"]
                            })
                            && input["packet"].as_u64()
                                > origin["frame"]["client_packet_seq"].as_u64()
                            && input["packet"].as_u64() <= input["last_packet"].as_u64()
                            && input["after"] == json!(TARGETS[0])
                            && input["material"] == "stone"
                            && input.get("observed_partner_identity") == Some(&Value::Null)
                            && v["observed_panels"] == old["observed_panels"],
                        "original shared-work sight lost or attributed to an unknown actor"
                    );
                } else {
                    physical_sync(&input, monitored)?;
                    if matches!(*id, "peer.checked" | "midpoint" | "complete") {
                        let ack = &v["local_submission"];
                        let id = ack["intent"]["id"]
                            .as_str()
                            .ok_or_else(|| eyre!("missing original action"))?;
                        let proof = custody::operation(&mut ledger, scope, &f, &old, &v, &input)?;
                        if !proof.is_null() {
                            custody_records.insert(id.to_owned(), proof);
                        }
                        let sha = persistence::digest(&serde_json::to_vec(ack)?)
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>();
                        ensure!(
                            packets.insert(id.to_owned(), json!(sha)).is_none(),
                            "repeated packet receipt"
                        );
                        let out = &ack["outgoing"];
                        ensure!(
                            out["type"] == "use_item_on"
                                && out["main_hand"] == true
                                && out["north"] == true
                                && out["support"]
                                    == old["pending"]["target"]["visible"]["position"]
                                && out["seq"].as_u64().is_some()
                                && out["sent_ms"].as_u64().is_some()
                                && out["sent_ms"].as_u64() <= input["stamp_ms"].as_u64(),
                            "no matching ordinary outgoing placement packet"
                        );
                        ensure!(
                            ack["intent"] == old["pending"]
                                && ack["mode"] == "local_enqueue"
                                && ack["stamp_ms"].as_u64().is_some()
                                && ack["stamp_ms"].as_u64() <= input["stamp_ms"].as_u64(),
                            "missing original local enqueue"
                        );
                        if actor == PEER {
                            peer_enqueue = ack.clone();
                        }
                    }
                    let (panels, stone) = observation(
                        &input,
                        actor,
                        branch,
                        v["world"].as_str().ok_or_else(|| eyre!("world"))?,
                    )?;
                    ensure!(
                        v["last_scene"]
                            == json!({"source":record,"session":input["session"],"game_tick":input["frame"]["latest_server_game_tick"]}),
                        "saved scene differs from the applied observation"
                    );
                    let (n, stock) = match *id {
                        "joint.before" => (0, 2),
                        "fit.left" => (0, 1),
                        "peer.checked" => (1, 0),
                        "fit.middle" => (1, 2),
                        "midpoint" | "resumed" | "fit.right" => (2, 1),
                        "complete" => (3, 0),
                        _ => return Err(eyre!("unexpected step")),
                    };
                    ensure!(
                        panels == [n > 0, n > 1, n > 2]
                            && stone == stock
                            && v["observed_panels"] == json!(panels)
                            && v["stone"] == stone
                            && v["identity"] == input["uuid"],
                        "wrong material or physical completion"
                    );
                    if !seen_uuid.is_null() {
                        ensure!(seen_uuid == input["uuid"], "different home account");
                    }
                    seen_uuid = input["uuid"].clone();
                    let tick = input["frame"]["latest_server_game_tick"]
                        .as_u64()
                        .ok_or_else(|| eyre!("unknown game time"))?;
                    if let Some((t, s)) = &last {
                        ensure!(
                            tick > *t && input["session"] != *s,
                            "reused connection or nonadvancing game time"
                        );
                    }
                    last = Some((tick, input["session"].clone()));
                    if *id == "joint.before" {
                        origin = input.clone();
                    }
                    if action {
                        let p = &v["pending"];
                        let target = TARGETS[n];
                        ensure!(
                            p["id"] == *id
                                && p["profile"] == "home.placement.v1"
                                && p["uuid"] == input["uuid"]
                                && p["body_epoch"] == 1
                                && p["motion"] == input["motion"]
                                && p["target"]["face"] == "north"
                                && input["frame"]["visible_cells"]
                                    .as_array()
                                    .is_some_and(|cells| cells.contains(&p["target"]["visible"]))
                                && input["frame"]["own_inventory"]["slots"]
                                    .as_array()
                                    .is_some_and(|slots| slots.contains(&p["selected"]))
                                && p["actor"] == actor
                                && p["scope"] == branch
                                && p["world"] == v["world"]
                                && p["writer_epoch"] == f.writer_epoch
                                && p["session"] == input["session"]
                                && p["target"]["expected_placed_at"] == json!(target)
                                && p["target"]["visible"]["position"] == json!([target[0], 201, 8])
                                && p["inventory_revision"]
                                    == input["frame"]["own_inventory"]["revision"]
                                && p["selected"]["quantity"] == stock
                                && p["origin_packet"] == input["frame"]["client_packet_seq"],
                            "action not bound to its observed prerequisites"
                        );
                        acts.push(id.to_string());
                    } else {
                        ensure!(
                            v["pending"].is_null(),
                            "settled phase with active placement"
                        );
                    }
                }
            }
            ensure!(
                v["inputs"] == json!(sources),
                "historical source index diverged"
            );
            old = v;
        }
        let mut records = db.outbox(scope, None)?;
        records.sort_by_key(|r| r.revision);
        ensure!(
            records.len() == acts.len(),
            "unexpected additional world operations"
        );
        for (r, id) in records.iter().zip(&acts) {
            ensure!(
                r.id == *id && r.delivery == persistence::Delivery::Confirmed,
                "unknown/missing operation cannot complete home"
            );
        }
        report.insert(actor.into(),json!({"scope":branch,"world":old["world"],"uuid":seen_uuid,"goal":old["goal"],"panels":old["observed_panels"],"stone":old["stone"],
             "revision":head.revision,"writer_epoch":head.writer_epoch,"sources":sources,"actions":acts,"packet_receipts":packets,"scope_confirmation":"observed_goal_state"}));
        if !custody_records.is_empty() {
            report[actor]["dispatch_custody"] = json!(custody_records);
        }
        if monitored {
            report[actor]["motion_profile"] = json!("protocol777.motion.v3");
        }
    }
    custody::continuity(&mut ledger, branch, midpoint_only)?;
    custody::journal_order(&mut ledger, branch, midpoint_only, &scenes, &report)?;
    ensure!(
        report[RES]["dispatch_custody"].is_object() == report[PEER]["dispatch_custody"].is_object()
            && report[RES]["motion_profile"] == report[PEER]["motion_profile"]
            && report[RES]["world"] == report[PEER]["world"]
            && report[RES]["uuid"] != report[PEER]["uuid"],
        "different world or indistinguishable accounts"
    );
    let origin_time = watched["origin"]["stamp_ms"]
        .as_u64()
        .ok_or_else(|| eyre!("missing pre-work observation"))?;
    let effect_time = watched["observed_ms"]
        .as_u64()
        .ok_or_else(|| eyre!("missing visible-change processing time"))?;
    let admitted = peer_enqueue["outgoing"]["sent_ms"]
        .as_u64()
        .ok_or_else(|| eyre!("missing partner submission time"))?;
    ensure!(
        origin_time <= admitted
            && admitted <= effect_time
            && peer_enqueue["intent"]["id"] == "fit.left"
            && peer_enqueue["intent"]["target"]["expected_placed_at"] == watched["after"]
            && peer_enqueue["intent"]["world"] == watched["world"],
        "independent original partner work and resident witness do not overlap"
    );
    Ok(
        json!({"collaboration":{"before_ms":origin_time,"peer_packet_ms":admitted,"own_change_ms":effect_time,"target":watched["after"],"own_inferred_partner":null},"format":if report[RES]["dispatch_custody"].is_object(){"g03.home.read.v4"}else if report[RES]["motion_profile"].is_string(){"g03.home.read.v3"}else{"g03.home.read.v2"},"scope":branch,"phase":if midpoint_only{"midpoint"}else{"finished"},"lives":report}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn synchronized_pose_requires_a_real_timed_absolute_login() {
        let v = json!({"stamp_ms":7,"login_packet":1,"frame":{"client_packet_seq":3,"body":{"position":[1,2,3]}},"motion":{"profile":"protocol777.motion.v2","gaps":[],"login":[{"seq":1,"received_ms":3}],"updates":[{"kind":"player_position","seq":2,"received_ms":5,"relative":{"x":false,"y":false,"z":false},"position":[1,2,3]}]}});
        physical_sync(&v, false).unwrap();
        assert!(physical_sync(&v, true).is_err());
        let mut live = v.clone();
        live["motion"]["profile"] = json!("protocol777.motion.v3");
        live["motion"]["through_seq"] = json!(3);
        live["motion"]["connection_errors"] = json!(0);
        live["motion"]["login"][0]["entity"] = json!(8);
        live["motion"]["updates"][0]["local_entity"] = json!(8);
        live["local_entity"] = json!(8);
        live["connection_monitored"] = json!(true);
        physical_sync(&live, true).unwrap();
        assert!(physical_sync(&live, false).is_err());
        for path in [
            "/connection_monitored",
            "/motion/through_seq",
            "/motion/connection_errors",
            "/local_entity",
        ] {
            let mut incomplete = live.clone();
            *incomplete.pointer_mut(path).unwrap() = Value::Null;
            assert!(physical_sync(&incomplete, true).is_err());
        }
        for path in [
            "/motion/updates/0/received_ms",
            "/motion/login/0/received_ms",
            "/stamp_ms",
            "/login_packet",
        ] {
            let mut x = v.clone();
            *x.pointer_mut(path).unwrap() = Value::Null;
            assert!(physical_sync(&x, false).is_err());
        }
        let mut x = v.clone();
        x["motion"]["updates"][0]["received_ms"] = json!(2);
        assert!(physical_sync(&x, false).is_err());
        let mut x = v.clone();
        x["motion"]["updates"][0]["relative"]["z"] = json!(true);
        assert!(physical_sync(&x, false).is_err());
        let mut x = v.clone();
        let extra = x["motion"]["updates"][0].clone();
        x["motion"]["updates"].as_array_mut().unwrap().push(extra);
        assert!(physical_sync(&x, false).is_err());
    }
}
