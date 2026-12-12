//! Resident input only. No console responses, target material or experiment timestamps.
use super::*;
use emo_minecraft_probe::construction_motion::covered;

pub(super) fn policy() -> String {
    format!("sha256:{}", sha(include_bytes!("projection.rs")))
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Sample {
    pub child: Process,
    pub started: Stamp,
    pub received: Stamp,
    pub read: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    pub id: String,
    pub source: Value,
    pub payload: String,
}
impl Input {
    pub fn value(&self) -> Result<Value> {
        Ok(serde_json::from_str(&self.payload)?)
    }
    pub fn schema(&self) -> Option<&'static str> {
        match self.source["source_id"].as_str()? {
            "inventory" => Some("InventorySnapshot"),
            "perception" => Some("PerceptionFrame"),
            "pause" => Some("ObservationGap"),
            _ => None,
        }
    }
    pub fn validate(&self, contracts: &Path, path: &Path) -> Result<()> {
        if let Some(schema) = self.schema() {
            ensure!(
                fs::read(path)? == self.payload.as_bytes(),
                "validation input changed"
            );
            let urn = format!("urn:emotion-ai:contracts:2026-12-08-v2#/$defs/{schema}");
            let output = Command::new(contracts)
                .env_clear()
                .args(["record", &urn])
                .arg(path)
                .output()?;
            ensure!(
                output.status.success()
                    && output.stdout == format!("valid {urn}\n").as_bytes()
                    && output.stderr.is_empty(),
                "invalid v2 {schema}"
            );
        }
        Ok(())
    }
}
fn source(name: &str, session: &str) -> Value {
    json!({"source_id":name,"source_boot_id":session,"source_seq":1})
}
fn pos(p: &Value, dim: &Value) -> Value {
    json!({"x":p[0],"y":p[1],"z":p[2],"dimension":dim})
}
fn fraction(v: &Value) -> Result<f64> {
    Ok(v.as_f64()
        .filter(|n| (0.0..=20.).contains(n))
        .ok_or_else(|| eyre!("missing vitals"))?
        / 20.)
}
fn inventory(inv: &Value) -> Result<()> {
    let slots = list(&inv["slots"])?;
    ensure!(
        inv["inventory_id"] == format!("own.{ACTOR}")
            && inv["owner_ref"] == ACTOR
            && inv["observed_complete"] == true
            && inv["visibility"] == "own_body"
            && inv["slot_layout_id"] == "java.777.player_menu"
            && slots.len() == 46,
        "wrong inventory"
    );
    for (i, s) in slots.iter().enumerate() {
        ensure!(
            *s == json!({"slot_id":format!("slot.{i}"),"item_ref":null,"component_digest":null,"quantity":0}),
            "invalid absolute slot {i}"
        );
    }
    Ok(())
}

impl Sample {
    pub fn observation(&self, id: &Identity) -> Result<Value> {
        let row: Value = serde_json::from_str(&self.read)?;
        let v = &row["value"];
        ensure!(
            canonical(&json!({"stage":"read","value":v}))? + "\n" == self.read
                && v["actor"] == ACTOR
                && v["uuid"] == uuid()
                && v["world"] == id.world
                && v["scope"] == id.branch,
            "wrong ordinary source"
        );
        self.received.since(self.started)?;
        let session = string(&v["session"])?;
        let born = session
            .strip_prefix(&format!("azalea.{}.", self.child.pid))
            .ok_or_else(|| eyre!("wrong session process"))?
            .parse::<u64>()?
            / 1000;
        ensure!(
            (self.started.utc_us..=self.received.utc_us).contains(&(born as i64)),
            "stale session"
        );
        let f = &v["frame"];
        let m = &v["motion"];
        let login = &m["login"][0];
        let p = &m["updates"][0];
        ensure!(
            v["connection_monitored"] == true
                && covered(m, &f["client_packet_seq"], &v["local_entity"])
                && p["kind"] == "player_position"
                && ["x", "y", "z"].iter().all(|k| p["relative"][*k] == false)
                && p["position"] == f["body"]["position"]
                && p["position"] == json!([8.5, 200., 8.5]),
            "uncertain body continuity"
        );
        let first = number(&login["seq"])?;
        let last = number(&f["client_packet_seq"])?;
        let inv = &f["own_inventory"];
        let b = &f["body"];
        let vital = &b["vitals"];
        ensure!(
            first > 0
                && v["login_packet"] == login["seq"]
                && f["protocol"] == 777
                && f["kind"] == "local_gateway_sample"
                && f["dimension"] == "minecraft:overworld"
                && f["vision_restricted"] == false
                && b["grounded"] == true
                && fraction(&vital["health_points"])? == 1.0
                && b["air_fraction"].is_null(),
            "ineligible live body"
        );
        let mut previous = self.started.mono_us / 1000;
        for t in [
            number(&login["received_ms"])?,
            number(&p["received_ms"])?,
            number(&v["stamp_ms"])?,
            self.received.mono_us / 1000,
        ] {
            ensure!(previous <= t, "out of session motion");
            previous = t;
        }
        let mut seqs = BTreeSet::new();
        for seq in [
            &p["seq"],
            &v["absolute_inventory_packet"],
            &vital["source_packet_seq"],
            &f["sight_source_packet_seq"],
        ] {
            let n = number(seq)?;
            ensure!(
                first < n && n <= last && seqs.insert(n),
                "missing or aliased packet lineage"
            );
        }
        ensure!(
            (number(&v["absolute_inventory_packet"])?..=last).contains(&number(&inv["revision"])?),
            "unbound inventory"
        );
        inventory(inv)?;
        let mut prior = first;
        for e in list(&f["own_events"])? {
            let n = number(&e["client_packet_seq"])?;
            ensure!(
                prior < n
                    && n <= last
                    && matches!(
                        e["kind"].as_str(),
                        Some("own_damage" | "own_hurt_animation")
                    ),
                "unexpected own event"
            );
            prior = n;
        }
        Ok(v.clone())
    }
    pub fn project(
        &self,
        id: &Identity,
        epoch: usize,
        old: Option<&Value>,
        step: u64,
    ) -> Result<Vec<Input>> {
        let v = self.observation(id)?;
        let session = string(&v["session"])?;
        let run = &id.runs[epoch - 1];
        let f = &v["frame"];
        let b = &f["body"];
        let vital = &b["vitals"];
        let dim = &f["dimension"];
        let tick = number(&f["latest_server_game_tick"])?;
        ensure!(
            tick > 0 && tick <= 9_007_199_254_740_991 / 50,
            "invalid SetTime"
        );
        let clock = json!({"world_id":id.world,"world_epoch":1,"world_boot_id":id.boot,"game_tick":tick,"world_sim_time_ms":tick*50,"core_step":step,"sim_time_ms":step*100,"received_at":self.received.utc()?});
        let identity = json!({"agent_id":ACTOR,"branch_id":id.branch,"run_id":run});
        let mut rows = vec![];
        let typed = |name: &str, boot: &str, kind: &str, mut doc: Value| -> Result<Input> {
            let source = source(name, boot);
            let key = format!("{name}.{epoch}");
            doc["schema_version"] = json!(2);
            doc["kind"] = json!(kind);
            doc["record_id"] = json!(key);
            doc["identity"] = identity.clone();
            doc["clock"] = clock.clone();
            doc["source"] = source.clone();
            Ok(Input {
                id: key,
                source,
                payload: canonical(&doc)?,
            })
        };
        if let Some(old) = old {
            let last = &old["clock"];
            ensure!(
                last["world_id"] == id.world
                    && last["world_boot_id"] == id.boot
                    && last["world_epoch"] == 1
                    && old["source"]["source_boot_id"] != session
                    && old["identity"]["run_id"] != *run
                    && tick > number(&last["game_tick"])?
                    && last["sim_time_ms"] == clock["sim_time_ms"],
                "invalid resume endpoints"
            );
            rows.push(typed("pause",run,"observation_gap",json!({"last_observed_game_tick":last["game_tick"],"last_observed_sim_time_ms":last["sim_time_ms"],"reason":"planned_pause","last_observed_clock":last,"last_confirmed_source":old["source"],"first_available_source":source("perception",session),"unobserved_events_imported_as_experience":false}))?);
        }
        let raw = format!("raw.{epoch}");
        rows.push(Input {
            id: raw.clone(),
            source: source("raw", session),
            payload: self.read.clone(),
        });
        let mut cells = vec![];
        let mut seen = BTreeSet::new();
        for c in list(&f["visible_cells"])? {
            let p: [i32; 3] = serde_json::from_value(c["position"].clone())?;
            ensure!(
                number(&c["sample_hits"])? > 0
                    && !string(&c["material"])?.is_empty()
                    && seen.insert(p),
                "ambiguous visual hit"
            );
            cells.push(json!({"position":pos(&c["position"],dim),"material":c["material"],"source_event_id":raw}));
        }
        ensure!(seen.contains(&[8, 201, 11]), "missing observed face");
        rows.push(typed(
            "inventory",
            session,
            "inventory_snapshot",
            json!({"inventory":f["own_inventory"],"perception_policy_digest":policy()}),
        )?);
        rows.push(typed("perception",session,"perception_frame",json!({"sensor_sequence":1,"own_inventory":f["own_inventory"],"perception_policy_digest":policy(),"entities":[],"audible_event_refs":[],"visible_cells":cells,
 "body":{"health_fraction":fraction(&vital["health_points"])?,"nutrition_fraction":fraction(&vital["food_points"])?,"satiety_fraction":fraction(&vital["saturation_points"])?,"air_fraction":null,
 "alive":number_or_float_positive(&vital["health_points"]),"grounded":b["grounded"],"hurt_recently":!list(&f["own_events"])?.is_empty(),"position":pos(&b["position"],dim),"normalization_profile_id":"java777.points20.v1"}}))?);
        Ok(rows)
    }
}
fn number_or_float_positive(v: &Value) -> bool {
    v.as_f64().is_some_and(|x| x > 0.)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn empty() -> Value {
        let slots:Vec<_>=(0..46).map(|i|json!({"slot_id":format!("slot.{i}"),"item_ref":null,"component_digest":null,"quantity":0})).collect();
        json!({"inventory_id":"own.HomeResident","owner_ref":ACTOR,"observed_complete":true,"visibility":"own_body","slot_layout_id":"java.777.player_menu","slots":slots})
    }
    #[test]
    fn no_imputed_slot_or_stock() {
        inventory(&empty()).unwrap();
        let mut missing = empty();
        missing["slots"].as_array_mut().unwrap().pop();
        assert!(inventory(&missing).is_err());
        for (key, bad) in [
            ("slot_id", json!("slot.1")),
            ("quantity", json!(1)),
            ("item_ref", json!("minecraft:stone")),
        ] {
            let mut inv = empty();
            inv["slots"][0][key] = bad;
            assert!(inventory(&inv).is_err());
        }
    }
    #[test]
    fn vitals_are_measured_and_bounded() {
        assert!(fraction(&Value::Null).is_err());
        assert!(fraction(&json!(21)).is_err());
        assert_eq!(fraction(&json!(13)).unwrap(), 0.65);
    }
}
