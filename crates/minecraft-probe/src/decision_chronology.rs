//! Compare the writer's observations of commits with its own later reads. The player
//! may capture several samples while the numeric process is restarting.
use super::*;

pub(super) fn stamp(row: &Value, key: &str) -> Result<u64> {
    row[key].as_u64().ok_or_else(|| eyre!("missing {key}"))
}

pub(super) fn registration(birth: &Value, branch: &str) -> Result<()> {
    let cohort = &birth["cohort"];
    let (series, _) = branch
        .rsplit_once('-')
        .ok_or_else(|| eyre!("invalid cohort scope"))?;
    ensure!(
        birth["epoch"] == 1
            && cohort["cases"] == json!([format!("{series}-hungry"), format!("{series}-full")])
            && cohort["registration"] == birth["registration"]
            && cohort["tools"] == birth["tools"]
            && birth["identity"]["qualification"] == "NOT_QUALIFIED"
            && birth["identity"]["profile"] == "REFERENCE_ONLY"
            && birth["identity"]["weights"]
                == "926efbd702046f957c1b55ca2f1baba7ac0934a9046db451d5f53ebf78b3bd48"
            && birth["identity"]["manifest"]
                == "31c4301443135ea884348587605ba439a69e1790c2b81ab28c339af195cf6013"
            && birth["tools"]["checkpoint_manifest"] == birth["identity"]["manifest"]
            && birth["tools"]["server"]
                == "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9",
        "registration, model or executable identity differs"
    );
    match cohort["format"].as_str() {
        Some("decision.cohort.v2") => ensure!(
            cohort["clock_domain"]
                .as_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                && cohort["host_boot"].as_str().is_some_and(|s| s.len() == 36),
            "missing registered clock domain"
        ),
        Some("decision.cohort.v1") => ensure!(
            cohort.get("clock_domain").is_none() && cohort.get("host_boot").is_none(),
            "unexpected legacy clock evidence"
        ),
        _ => bail!("unknown decision cohort"),
    }
    Ok(())
}

pub(super) fn journal(s: Scope, n: u64) -> Result<()> {
    let mut facts =
        postgres::Client::connect(&std::env::var("EMO_DATABASE_URL")?, postgres::NoTls)?;
    let rows = facts.query_one(
        "SELECT count(*) FROM emo_store.applied_inputs a JOIN emo_store.input_journal j USING(agent_id,branch_id,record_id)
         CROSS JOIN LATERAL (SELECT convert_from(j.payload,'UTF8')::jsonb->'cycle' c) x
         WHERE a.agent_id=$1 AND a.branch_id=$2 AND a.revision BETWEEN 2 AND $3
         AND a.position=0 AND j.record_id='hud.'||j.source_seq::text AND a.revision=j.source_seq+1
         AND j.world_id=j.branch_id AND j.world_epoch=1 AND j.source_id='ordinary.decision.samples'
         AND j.source_boot_id=x.c->>'session'
         AND j.world_boot_id=encode(sha256(convert_to(x.c->>'world_incarnation','UTF8')),'hex')",
        &[&s.agent_id,&s.branch_id,&(n as i64+1)])?;
    ensure!(
        rows.get::<_, i64>(0) == n as i64,
        "durable journal source or revision differs"
    );
    Ok(())
}

pub(super) fn capture(row: &Value, previous: &Value, cohort: &Value, due: u64) -> Result<()> {
    let c = &row["cycle"];
    let cap = stamp(c, "capture_ms")?;
    let timing = &c["timing"];
    if !timing.is_null() {
        let wake = stamp(timing, "wake_ms")?;
        let acquired = stamp(timing, "ecs_acquired_ms")?;
        ensure!(
            due <= wake && wake <= acquired && acquired <= cap && timing["capture_ms"] == cap,
            "impossible player capture interval"
        );
    }
    ensure!(
        cap.checked_sub(due).is_some_and(|dt| dt < 100)
            && row["person"]["clock_domain"] == cohort["clock_domain"]
            && (cohort["host_boot"].is_null() || c["host_boot"] == cohort["host_boot"])
            && (previous.is_null()
                || [
                    "host_boot",
                    "world_incarnation",
                    "session",
                    "uuid",
                    "entity",
                    "origin_ms",
                    "login_packet",
                    "generation"
                ]
                .iter()
                .all(|key| c[*key] == previous[*key])),
        "physical clock domain or login changed"
    );
    let new = c["new_carriers"]
        .as_array()
        .ok_or_else(|| eyre!("missing carrier set"))?;
    let mut seq = if previous.is_null() {
        0
    } else {
        stamp(previous, "watermark")?
    };
    let mut time = if previous.is_null() {
        0
    } else {
        stamp(previous, "capture_ms")?
    };
    for item in new {
        let current = item[0]
            .as_u64()
            .ok_or_else(|| eyre!("invalid carrier sequence"))?;
        let ts = item[1]
            .as_u64()
            .ok_or_else(|| eyre!("invalid carrier time"))?;
        ensure!(
            item.as_array().is_some_and(|v| v.len() == 5)
                && seq < current
                && current <= stamp(c, "watermark")?
                && time <= ts
                && ts <= cap,
            "discontinuous carrier evidence"
        );
        seq = current;
        time = ts;
    }
    ensure!(
        (!previous.is_null() || new.len() == 1)
            && new.last().unwrap_or(&previous["carrier"]) == &c["carrier"]
            && (previous.is_null() || stamp(c, "watermark")? >= stamp(previous, "watermark")?),
        "held carrier differs"
    );
    Ok(())
}

pub(super) struct WriterClock {
    lower: u64,
    pub restart: Value,
    restart_source: Option<(Value, String)>,
    legacy_restart: bool,
    pub meal_ack: Option<u64>,
    pub decisions: Vec<Value>,
}

impl WriterClock {
    pub fn new(b: &Value) -> Result<Self> {
        Ok(Self {
            lower: stamp(&b["cohort"], "registered_ms")?,
            restart: Value::Null,
            restart_source: None,
            // The first archived operator recorded only the restored snapshot digest.
            legacy_restart: b["tools"]["operator"]
                == "66e3d8c722fab26e87238598b619fdc5a17681d3fba940f79ac2ec5b73d8d00f",
            meal_ack: None,
            decisions: Vec::new(),
        })
    }

    fn parent(&mut self, tick: u64, row: &Value, received: Option<u64>) -> Result<()> {
        let ack = stamp(row, "parent_ack_ms")?;
        ensure!(
            self.lower <= ack && received.is_none_or(|r| ack <= r),
            "committed parent acknowledgement outside writer order at {tick}"
        );
        if let Some(last) = self.decisions.last_mut()
            && last["tick"].as_u64() == tick.checked_sub(1)
        {
            last["commit_ack_ms"] = json!(ack);
        }
        if tick == 606 {
            self.meal_ack = Some(ack);
        }
        let r = &row["worker_restart"];
        if tick == 611 && (received.is_some() || !r.is_null()) {
            let (snapshot, bytes) = self
                .restart_source
                .as_ref()
                .ok_or_else(|| eyre!("missing durable restart source"))?;
            let restored = stamp(r, "ack_ms")?;
            let old = stamp(r, "old_pid")?;
            let fresh = stamp(r, "fresh_pid")?;
            ensure!(
                r["restored_tick"] == 610
                    && r["snapshot_sha256"] == *snapshot
                    && (r["durable_frame_sha256"] == *bytes
                        || (self.legacy_restart && r.get("durable_frame_sha256").is_none()))
                    && old > 0
                    && fresh > 0
                    && old != fresh
                    && ack <= restored
                    && received.is_none_or(|next| restored <= next),
                "invalid durable restart or restore interval"
            );
            self.restart = r.clone();
        }
        ensure!(r == &self.restart, "recorded restore proof changed");
        Ok(())
    }

    pub fn step(
        &mut self,
        tick: u64,
        restart_digest: Option<String>,
        row: &Value,
        cap: u64,
    ) -> Result<()> {
        let received = stamp(row, "received_ms")?;
        self.parent(tick, row, Some(received))?;
        ensure!(
            received.checked_sub(cap).is_some_and(|dt| dt < 4000),
            "expired capture or wrong writer clock"
        );
        self.lower = if [605, 655].contains(&tick) {
            let issued = stamp(row, "issued_ms")?;
            let selected = stamp(row, "selected_ms")?;
            ensure!(
                received <= issued && issued <= selected,
                "invalid decision issuance or selection order"
            );
            self.decisions.push(json!({"tick":tick,"revision":tick+1,"capture_ms":cap,"received_ms":received,"issued_ms":issued,"selected_ms":selected,"commit_ack_ms":null}));
            selected
        } else {
            ensure!(
                row["issued_ms"].is_null() && row["selected_ms"].is_null(),
                "unregistered decision time"
            );
            received
        };
        if let Some(digest) = restart_digest {
            self.restart_source = Some((row["snapshot_sha256"].clone(), digest));
        }
        Ok(())
    }

    pub fn end(&mut self, n: u64, end: &Value) -> Result<()> {
        self.parent(n + 1, end, None)
    }
}

/// The numerical worker stores HUD scalars as native f32; the ECS JSON renders
/// some of the same values through f64. Compare their f32 bits in those slots.
pub(super) fn numeric_sample(mut saved: Value, mut observed: Value) -> Result<bool> {
    type Carrier = (u64, u64, f32, u32, f32);
    fn take<T: serde::de::DeserializeOwned>(v: &mut Value, key: &str) -> Result<T> {
        Ok(serde_json::from_value(
            v.as_object_mut()
                .and_then(|o| o.remove(key))
                .ok_or_else(|| eyre!("missing numeric {key}"))?,
        )?)
    }
    Ok(
        take::<Carrier>(&mut saved, "carrier")? == take::<Carrier>(&mut observed, "carrier")?
            && take::<Vec<Carrier>>(&mut saved, "new_carriers")?
                == take::<Vec<Carrier>>(&mut observed, "new_carriers")?
            && take::<(u64, f32)>(&mut saved, "own_hp")?
                == take::<(u64, f32)>(&mut observed, "own_hp")?
            && saved == observed,
    )
}
