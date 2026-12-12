//! The single writer owns source identity, reference decisions, reservation and target windows.
use super::*;
use decision_worker::Numeric;
use emo_minecraft_probe::hud::{self, ACTOR, Hud, continuous_case as case, hash};
use persistence::{Commit, Message, Scope, Source, Store, Writer};
use serde_json::{Value, json};
pub(super) fn now() -> Result<u64> {
    Ok(lifecycle_clock::millis()?)
}
pub(super) fn db() -> Result<Store> {
    Ok(Store::connect(&std::env::var("EMO_DATABASE_URL")?)?)
}
pub(super) fn scope(branch: &str) -> Result<Scope<'_>> {
    case::arm(branch)?;
    Ok(Scope {
        agent_id: ACTOR,
        branch_id: branch,
    })
}
pub(super) fn commit(
    db: &mut Store,
    w: Writer,
    rev: i64,
    id: &str,
    value: &Value,
    source: Option<&str>,
    op: Option<&Value>,
) -> Result<()> {
    let payload = op.map(serde_json::to_vec).transpose()?;
    let messages: Vec<_> = payload
        .as_deref()
        .map(|p| Message {
            id: "meal.605",
            payload: p,
        })
        .into_iter()
        .collect();
    let bytes = serde_json::to_vec(value)?;
    db.commit(
        w,
        Commit {
            id,
            expected_revision: rev,
            state: &bytes,
            digest: persistence::digest(&bytes),
            inputs: &source.into_iter().collect::<Vec<_>>(),
            messages: &messages,
        },
    )?;
    Ok(())
}
pub(super) fn config() -> Value {
    json!({"format":"decision.registration.v1","plan_sha256":case::REG,"plan":case::PLAN,"ticks":930,"period_ms":100,"origins":[605,655],"target_ms":[30000,30100],"allowed":"REFERENCE_ONLY","live":false,"credit":hud::credits(),"max_capture_backlog_ms":4000,"incumbent_profile":hash(hud::PROFILE.as_bytes())})
}
pub(super) fn empty() -> Value {
    json!({"format":"decision.history.v1","target":null,"target_origin":null,"decisions":[],"opened_operation":null,"receipt":null,"sent":0})
}
pub(super) fn observe(row: &Value, scope: &str, tick: u64) -> Result<Hud> {
    let c = &row["cycle"];
    let p = &row["person"];
    let h: Hud = serde_json::from_value(p["hud"].clone())?;
    let meta = h
        .transfer
        .as_ref()
        .ok_or_else(|| eyre!("no ordinary identity"))?;
    ensure!(
        row["format"] == "decision.ordinary.v1"
            && c["format"] == "ordinary.hud.cycle.v1"
            && c["sample_id"] == format!("hud.{tick}")
            && c["actor"] == ACTOR
            && h.actor == ACTOR
            && c["living"] == true
            && h.normal
            && !h.known_death
            && c["survival"] == true
            && h.survival
            && c["tick"] == tick
            && c["scope"] == scope
            && c["epoch"] == 1
            && case::origin(&h, scope)
            && c["generation"] == h.generation
            && c["entity"] == json!(h.entity)
            && c["session"] == h.session
            && c["uuid"] == meta["entity_uuid"]
            && c["host_boot"] == meta["host_boot"]
            && c["world_incarnation"] == meta["world_incarnation"]
            && c["login_packet"] == json!(h.login)
            && c["capture_ms"] == h.stamp_ms
            && c["watermark"] == h.watermark
            && c["own_hp"] == json!(h.hp)
            && h.hud
                .is_some_and(|(i, hp, f, s)| c["carrier"]
                    == json!([i, meta["carrier_received_ms"], hp, f, s]))
            && p["position"].as_array().is_some_and(
                |p| p.len() == 3 && p.iter().all(|x| x.as_f64().is_some_and(f64::is_finite))
            )
            && p["sight_eligible"].is_boolean()
            && p["outgoing_use_count"].as_u64().is_some_and(|n| n <= 1),
        "incoherent ordinary ECS sample"
    );
    Ok(h)
}
pub(super) fn candidates(h: &Hud, pending: bool) -> (Vec<&'static str>, Value) {
    let present = h.food().is_some() && h.survival;
    let meal = h.eligibility() == "eligible" && !pending;
    let mut branches = Vec::new();
    if meal {
        branches.push("eat");
    }
    if present {
        branches.push("rest");
    }
    (
        branches,
        json!([{"candidate":"meal","mapped":"eat","feasible":meal},{"candidate":"rest","mapped":"rest","feasible":present,"interpretation":"synthetic conditional comparison"},{"candidate":"observe","mapped":null,"feasible":present}]),
    )
}
pub(super) fn effect(previous: &mut Value, row: &Value, h: &Hud) -> Result<()> {
    let p = &row["person"];
    let count = p["outgoing_use_count"]
        .as_u64()
        .ok_or_else(|| eyre!("missing action count"))?;
    let old = previous["sent"]
        .as_u64()
        .ok_or_else(|| eyre!("missing previous local count"))?;
    ensure!(
        count >= old && count <= 1 && (count == 0 || previous["opened_operation"].is_object()),
        "unbound outbound count"
    );
    let receipt = &p["local_result"];
    if receipt.is_object() {
        let intent = &previous["opened_operation"];
        ensure!(
            intent.is_object()
                && (previous["receipt"].is_null() || previous["receipt"] == *receipt),
            "lost or replaced original enqueue"
        );
        if receipt["denied"].is_null() {
            let at: Hud = serde_json::from_value(receipt["own_at_enqueue"].clone())?;
            let time = receipt["enqueue_ms"]
                .as_u64()
                .ok_or_else(|| eyre!("missing physical enqueue"))?;
            ensure!(
                count == 1
                    && receipt["operation"] == *intent
                    && receipt["kind"] == "ordinary.use_item_air"
                    && receipt["outgoing_ordinal"] == 1
                    && receipt["hand"] == "main"
                    && receipt["protocol"] == 777
                    && receipt["packet_body"]
                        .as_array()
                        .is_some_and(|a| !a.is_empty())
                    && at.same_body(h)
                    && case::origin(
                        &at,
                        intent["scope"]
                            .as_str()
                            .ok_or_else(|| eyre!("no intent scope"))?
                    )
                    && [
                        "host_boot",
                        "world_incarnation",
                        "entity_uuid",
                        "login_received_ms"
                    ]
                    .iter()
                    .all(|key| at.transfer.as_ref().map(|v| &v[*key])
                        == h.transfer.as_ref().map(|v| &v[*key]))
                    && at.stamp_ms <= time
                    && time <= h.stamp_ms
                    && intent["expiry_ms"]
                        .as_u64()
                        .is_some_and(|expiry| time < expiry),
                "wrong original packet or interval"
            );
        } else {
            ensure!(
                count == 0
                    && receipt["denied"].is_string()
                    && receipt.as_object().is_some_and(|r| r.len() == 1),
                "invalid denied action receipt"
            );
        }
        previous["receipt"] = receipt.clone();
    } else {
        ensure!(
            previous["receipt"].is_null(),
            "missing previous local receipt"
        );
    }
    previous["sent"] = json!(count);
    Ok(())
}
pub(super) struct Evaluation {
    pub issued: Option<u64>,
    pub selected: Option<u64>,
    pub state: Value,
    pub operation: Option<Value>,
    pub history: Value,
}
pub(super) fn step(
    worker: &mut Numeric,
    prev: &Value,
    source: &str,
    branch: &str,
    tick: u64,
) -> Result<Evaluation> {
    let row: Value = serde_json::from_str(source)?;
    let h = observe(&row, branch, tick)?;
    let mut history = prev.clone();
    effect(&mut history, &row, &h)?;
    let pending = history["opened_operation"].is_object();
    let decision_tick = [605, 655].contains(&tick);
    let (hypotheses, _) = candidates(&h, pending);
    let model = worker.call(
        json!({"scope":branch,"source":source,"actions":if decision_tick{hypotheses}else{vec![]}}),
    )?;
    ensure!(
        model["tick"] == tick
            && model["snapshot"]
                .as_str()
                .is_some_and(|v| hash(v.as_bytes()) == model["snapshot_sha256"])
            && model["forecasts"].is_object() == decision_tick,
        "different worker origin/state"
    );
    let issued = decision_tick.then(now).transpose()?;
    let scores = decision_tick
        .then(|| hud::decision(&h, pending))
        .transpose()?;
    let selected = decision_tick.then(now).transpose()?;
    let proposal = finish_history(&mut history, &row, &h, &model, scores.as_ref(), source)?;
    Ok(Evaluation {
        issued,
        selected,
        state: model,
        operation: proposal,
        history,
    })
}
/// Assemble the journal deterministically from the original sample and the issued forecast.
pub(super) fn finish_history(
    history: &mut Value,
    row: &Value,
    h: &Hud,
    model: &Value,
    scores: Option<&Value>,
    source: &str,
) -> Result<Option<Value>> {
    let branch = row["cycle"]["scope"]
        .as_str()
        .ok_or_else(|| eyre!("missing scope"))?;
    let tick = row["cycle"]["tick"]
        .as_u64()
        .ok_or_else(|| eyre!("missing tick"))?;
    let mut proposal = None;
    if let Some(scores) = scores {
        if tick == 605
            && case::arm(branch)? == "hungry"
            && scores["choice"]["selected"] == "meal"
            && h.eligibility() == "eligible"
        {
            proposal = Some(case::intent(h, branch)?);
        }
        let (_, mapping) = candidates(h, history["opened_operation"].is_object());
        let decision = json!({"tick":tick,"source":row["cycle"]["sample_id"],"sample_sha256":hash(source.as_bytes()),"snapshot_sha256":model["snapshot_sha256"],"eligibility":h.eligibility(),"mapping":mapping,"forecasts":model["forecasts"],"actual_policy":scores,"authority":"REFERENCE_ONLY","intent":proposal,"qualification":"NOT_QUALIFIED"});
        history["decisions"]
            .as_array_mut()
            .ok_or_else(|| eyre!("missing decision journal"))?
            .push(decision);
        if let Some(op) = &proposal {
            history["opened_operation"] = op.clone();
        }
        if tick == 605 {
            history["target_origin"] = json!({"tick":605,"capture_ms":h.stamp_ms,"uuid":row["cycle"]["uuid"],"session":h.session,"initial_food":h.food(),"source":row["cycle"]["sample_id"]});
        }
    }
    if let Some(start) = history["target_origin"]["capture_ms"].as_u64()
        && history["target"].is_null()
    {
        let elapsed = h
            .stamp_ms
            .checked_sub(start)
            .ok_or_else(|| eyre!("physical clock reversal"))?;
        if (30000..30100).contains(&elapsed) {
            let carrier = row["cycle"]["carrier"][1]
                .as_u64()
                .ok_or_else(|| eyre!("carrier time"))?;
            history["target"] = json!({"status":"observed","tick":tick,"sample_ms":h.stamp_ms,"elapsed_ms":elapsed,"nutrition":h.food(),"carrier_seq":row["cycle"]["carrier"][0],"carrier_ms":carrier,
            "carrier_in_window":carrier.checked_sub(start).is_some_and(|dt|(30000..30100).contains(&dt)),"new_carriers":row["cycle"]["new_carriers"],"causal_attribution":null});
        } else if elapsed >= 30100 {
            history["target"] =
                json!({"status":"missing_window","elapsed_ms":elapsed,"nutrition":null});
        }
    }
    Ok(proposal)
}
pub(super) fn ingest(db: &mut Store, w: Writer, tick: u64, raw: &str, row: &Value) -> Result<()> {
    let c = &row["cycle"];
    let id = format!("hud.{tick}");
    db.ingest(
        w,
        &id,
        Source {
            world_id: w.scope.branch_id,
            world_epoch: 1,
            world_boot_id: &hash(
                c["world_incarnation"]
                    .as_str()
                    .ok_or_else(|| eyre!("no world"))?
                    .as_bytes(),
            ),
            source_id: "ordinary.decision.samples",
            source_boot_id: c["session"].as_str().ok_or_else(|| eyre!("no login"))?,
            source_seq: tick.try_into()?,
        },
        raw.as_bytes(),
    )?;
    Ok(())
}
