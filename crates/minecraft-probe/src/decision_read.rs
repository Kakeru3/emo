//! Cold inspection and independent numeric reruns. Both read immutable inputs; only re-experiment artifacts are written.
use super::*;
use decision_case as state;
use decision_worker::Numeric;
use emo_minecraft_probe::hud::{self, continuous_case as case, hash};
use persistence::{Delivery, Scope, Store};
use serde_json::{Value, json};
#[path = "decision_chronology.rs"]
mod chronology;
fn frame(db: &mut Store, s: Scope, rev: u64) -> Result<(persistence::Frame, Value)> {
    let f = db
        .frame(s, Some(rev.try_into()?))?
        .ok_or_else(|| eyre!("missing committed revision {rev}"))?;
    let v: Value = serde_json::from_slice(&f.state)?;
    ensure!(
        f.revision == rev as i64
            && f.writer_epoch == 1
            && f.digest == persistence::digest(&f.state)
            && v["scope"] == s.branch_id,
        "wrong frame identity"
    );
    Ok((f, v))
}
fn snapshot(v: &Value) -> Result<&str> {
    let raw = v["snapshot"]
        .as_str()
        .ok_or_else(|| eyre!("missing numeric closure"))?;
    ensure!(
        v["snapshot_sha256"] == hash(raw.as_bytes()),
        "corrupted numeric closure"
    );
    Ok(raw)
}
struct Extent {
    n: u64,
    terminal: Option<Value>,
    birth: Value,
}
fn extent(db: &mut Store, s: Scope) -> Result<Extent> {
    let head = db
        .frame(s, None)?
        .ok_or_else(|| eyre!("no such resident experiment"))?;
    let (birth, b) = frame(db, s, 1)?;
    ensure!(
        birth.commit_id == "birth"
            && birth.inputs.is_empty()
            && birth.message_ids.is_empty()
            && b["format"] == "decision.birth.v1"
            && b["registration"] == state::config()
            && b["cohort"]["cases"]
                .as_array()
                .is_some_and(|a| a.contains(&json!(s.branch_id)))
            && b["history"] == state::empty(),
        "wrong cohort or birth"
    );
    chronology::registration(&b, s.branch_id)?;
    snapshot(&b)?;
    let (n, terminal) = if head.commit_id == "end" {
        let (_, end) = frame(db, s, head.revision.try_into()?)?;
        let n = end["samples"]
            .as_u64()
            .ok_or_else(|| eyre!("missing observed extent"))?;
        ensure!(
            head.revision == n as i64 + 2
                && head.message_ids.is_empty()
                && head.inputs.is_empty()
                && end["format"] == "decision.end.v1"
                && end["completed"].is_boolean()
                && (end["completed"] == true) == end["error"].is_null()
                && (end["completed"] != true || n == 930)
                && end["credit"] == hud::credits(),
            "wrong terminal"
        );
        (n, Some(end))
    } else {
        let n = u64::try_from(head.revision - 1)?;
        ensure!(
            head.commit_id
                == if n == 0 {
                    "birth".into()
                } else {
                    format!("step.{n}")
                },
            "unexpected open head"
        );
        (n, None)
    };
    ensure!(n <= 930, "wrong extent");
    Ok(Extent {
        n,
        terminal,
        birth: b,
    })
}
fn input(db: &mut Store, s: Scope, t: u64) -> Result<(Value, String, Value, Option<String>)> {
    let (f, v) = frame(db, s, t + 1)?;
    let id = format!("hud.{t}");
    let raw = String::from_utf8(
        db.input(s, &id)?
            .ok_or_else(|| eyre!("missing original source"))?,
    )?;
    let row: Value = serde_json::from_str(&raw)?;
    let intent = v["history"]["opened_operation"].is_object() && t == 605;
    ensure!(
        v["format"] == "decision.step.v1"
            && v["tick"] == t
            && v["parent_revision"] == t
            && f.commit_id == format!("step.{t}")
            && f.inputs == [id]
            && f.message_ids
                == if intent {
                    vec!["meal.605".to_owned()]
                } else {
                    vec![]
                }
            && v["sample_sha256"] == hash(raw.as_bytes()),
        "broken original source or outbox link"
    );
    snapshot(&v)?;
    state::observe(&row, s.branch_id, t)?;
    Ok((v, raw, row, (t == 610).then(|| hash(&f.state))))
}
pub(super) fn inspect(branch: &str) -> Result<Value> {
    let s = state::scope(branch)?;
    let mut db = state::db()?;
    let e = extent(&mut db, s)?;
    inspect_extent(&mut db, s, &e)
}
fn inspect_extent(db: &mut Store, s: Scope, e: &Extent) -> Result<Value> {
    let branch = s.branch_id;
    chronology::journal(s, e.n)?;
    let mut writer = chronology::WriterClock::new(&e.birth)?;
    let mut source_chain = e.birth["identity"]["registration"].clone();
    let mut h = state::empty();
    let mut prev = Value::Null;
    let mut send = Value::Null;
    let mut after = Value::Null;
    let mut carriers = 0;
    let mut held = 0;
    let mut partial = Value::Null;
    let mut last_snapshot = e.birth["snapshot_sha256"].clone();
    let mut clocks = vec![0, 0, 0];
    let runtime = &e.birth["cohort"]["runtime"];
    ensure!(
        runtime.is_null() || *runtime == case::runtime(),
        "unknown execution registration"
    );

    let mut subsequent = Vec::new();
    let mut original_hand = None;
    for t in 1..=e.n {
        let (v, raw, row, restart_digest) = input(db, s, t)?;
        if !runtime.is_null() {
            ensure!(
                case::runtime_witness(&row["person"]["runtime_witness"]),
                "missing actual registered thread pools"
            );
        } else {
            ensure!(
                row["person"]["runtime_witness"].is_null(),
                "unexpected platform in default-pool cohort"
            );
        }
        let c = &row["cycle"];
        let person = state::observe(&row, branch, t)?;
        let state = &v["history"];
        let cap = person.stamp_ms;
        let due = c["origin_ms"]
            .as_u64()
            .and_then(|x| x.checked_add(100 * t))
            .ok_or_else(|| eyre!("missing clock"))?;
        chronology::capture(&row, &prev, &e.birth["cohort"], due)?;
        ensure!(
            c["world_incarnation"] == e.birth["world"],
            "wrong registered world"
        );
        writer.step(t, restart_digest, &v, cap)?;
        source_chain = json!(hash(&serde_json::to_vec(&(
            &source_chain,
            &v["sample_sha256"]
        ))?));
        #[derive(serde::Deserialize)]
        struct NumericSource {
            source_chain: String,
            tick: u64,
            previous: Value,
            group_updates: [u64; 3],
        }
        let sn: NumericSource = serde_json::from_str(
            v["snapshot"]
                .as_str()
                .ok_or_else(|| eyre!("missing numeric closure"))?,
        )?;
        ensure!(
            source_chain == sn.source_chain
                && sn.tick == t
                && chronology::numeric_sample(sn.previous, c.clone())?
                && sn.group_updates == [t, t / 10, t / 600],
            "snapshot source or recurrent clocks differ at {t}"
        );
        let pending = h["opened_operation"].is_object();
        state::effect(&mut h, &row, &person)?;
        let events = c["new_carriers"]
            .as_array()
            .ok_or_else(|| eyre!("unmeasured carrier set"))?;
        carriers += events.len();
        held += usize::from(events.is_empty());
        let decision_tick = [605, 655].contains(&t);
        let score = decision_tick
            .then(|| hud::decision(&person, pending))
            .transpose()?;
        let forecast = if decision_tick {
            let latest = state["decisions"]
                .as_array()
                .and_then(|a| a.last())
                .ok_or_else(|| eyre!("missing issued decision"))?;
            let forecast = &latest["forecasts"];
            let rows = forecast["rows"]
                .as_array()
                .ok_or_else(|| eyre!("missing prospective branches"))?;
            let (actions, _) = state::candidates(&person, pending);
            ensure!(
                forecast["source_chain"] == source_chain
                    && forecast["tick"] == t
                    && forecast["sample"] == c["sample_id"]
                    && forecast["manifest"] == e.birth["identity"]["manifest"]
                    && forecast["weights"] == e.birth["identity"]["weights"]
                    && forecast["anchor_mask"] == json!([true, false, false])
                    && forecast["horizon_ticks"] == json!([10, 50, 300, 6000, 36000])
                    && forecast["columns"]
                        == json!([
                            "nutrition_fraction",
                            "fatigue_fraction",
                            "project_fraction",
                            "task_success_logit",
                            "promise_kept_logit",
                            "partner_response_logit"
                        ])
                    && forecast["nutrition_persistence"].as_f64().map(|v| v as f32)
                        == person.food().map(|v| v as f32 / 20.)
                    && rows.len() == actions.len()
                    && rows
                        .iter()
                        .zip(actions)
                        .all(|(r, action)| r["action"] == action
                            && r["transition"].as_str().is_some_and(
                                |v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())
                            )
                            && ["logits", "readout"]
                                .iter()
                                .all(|k| r[*k].as_array().is_some_and(|a| a.len() == 30
                                    && a.iter().all(|v| v
                                        .as_u64()
                                        .and_then(|x| u32::try_from(x).ok())
                                        .is_some_and(|bits| f32::from_bits(bits).is_finite()))))),
                "different forecast origin, mask or readout at {t}"
            );
            partial = state["decisions"].clone();
            if t == 605 {
                original_hand = Some(person.clone());
            }
            forecast
        } else {
            &Value::Null
        };
        let model = json!({"forecasts":forecast,"snapshot_sha256":v["snapshot_sha256"]});
        state::finish_history(&mut h, &row, &person, &model, score.as_ref(), &raw)?;
        ensure!(
            h == *state,
            "stored history differs from original source at {t}"
        );
        if state["sent"] == 1 && send.is_null() && !state["receipt"]["enqueue_ms"].is_null() {
            let rec = &state["receipt"];
            let pre = original_hand
                .as_ref()
                .ok_or_else(|| eyre!("no original choice"))?;
            let (at, stamp) =
                hud_trial::check_ordinary_packet(pre, &case::intent(pre, branch)?, rec)?;
            let ack = writer
                .meal_ack
                .ok_or_else(|| eyre!("missing committed choice acknowledgement"))?;
            ensure!(
                ack <= at.stamp_ms
                    && at.stamp_ms <= stamp
                    && stamp <= cap
                    && subsequent.iter().all(|v: &Value| if v["count"] == 0 {
                        v["capture_ms"].as_u64().is_some_and(|n| n <= stamp)
                    } else {
                        v["capture_ms"].as_u64().is_some_and(|n| stamp <= n)
                    }),
                "enqueue outside committed decision or observed source interval"
            );
            send = json!({"tick_first_seen":t,"local_ms":stamp,"commit_ack_ms":ack,"operation":rec["operation"],"packet":rec["packet_body"]});
        }
        if t > 605 && after.is_null() {
            subsequent.push(json!({"count":state["sent"],"tick":t,"session":person.session,"capture_ms":cap,"source":c["sample_id"],"actual_nutrition":person.food(),"carrier":c["carrier"]}));
            if let Some(stamp) = send["local_ms"].as_u64()
                && let Some(first) = subsequent.iter().find(|v| {
                    v["count"] == 1 && v["capture_ms"].as_u64().is_some_and(|ts| ts >= stamp)
                })
            {
                after = first.clone();
                after.as_object_mut().unwrap().remove("count");
                subsequent.clear();
            }
        }
        if t == e.n {
            clocks = sn.group_updates.to_vec();
        }
        prev = c.clone();
        last_snapshot = v["snapshot_sha256"].clone();
    }
    if let Some(end) = &e.terminal {
        writer.end(e.n, end)?;
        ensure!(end["history"] == h, "terminal history diverged");
    }
    let deliveries = original_outbox(db, s, e.n, &h, &prev)?;
    let forecast = partial
        .get(0)
        .and_then(|d| d["forecasts"]["rows"].as_array())
        .and_then(|rows| rows.iter().find(|v| v["action"] == "eat"))
        .and_then(|v| v["readout"][12].as_u64())
        .and_then(|v| u32::try_from(v).ok())
        .map(f32::from_bits);
    let observed = h["target"]["nutrition"].as_u64().map(|v| v as f32 / 20.);
    let selected_comparison = if !send.is_null()
        && let Some((forecast, observed)) = forecast.zip(observed)
    {
        let held = partial[0]["forecasts"]["nutrition_persistence"]
            .as_f64()
            .ok_or_else(|| eyre!("missing held-current comparator"))?;
        json!({"conditional_forecast":forecast,"persistence_forecast":held,"observed":observed,"diagnostic_absolute_error":(forecast-observed).abs(),"persistence_absolute_error":(held-f64::from(observed)).abs(),"causal_attribution":null})
    } else {
        Value::Null
    };
    let origin_food = original_hand.as_ref().and_then(|h| h.food());
    let prepared = origin_food.map(|food| {
        if branch.ends_with("-full") {
            food == 20
        } else {
            food < 20
        }
    });
    Ok(
        json!({"execution_profile":if runtime.is_null(){"azalea.default"}else{"azalea.bevy-pools.v1"},"registered_case":case::arm(branch)?,"observed_origin_matches_preparation":prepared,"source_high_water_revision":e.n+1+u64::from(e.terminal.is_some()),"delivery_read_at_inspection":true,"selected_meal_comparison":selected_comparison,"scope":branch,"source_revision":e.n+1+u64::from(e.terminal.is_some()),"samples":e.n,"completed":e.terminal.as_ref().and_then(|v|v["completed"].as_bool()),"error":e.terminal.as_ref().map(|v|&v["error"]),
    "chronology":{"clock_domain":e.birth["cohort"]["clock_domain"],"decisions":writer.decisions,"restart":writer.restart},"source_identity":{"uuid":prev["uuid"],"world":prev["world_incarnation"],"host_boot":prev["host_boot"],"session":prev["session"]},"actual_carriers":carriers,"held_only":held,"updates":clocks,"snapshot_sha256":last_snapshot,
    "decisions":partial,"reference_sends":h["sent"],"store_delivery":deliveries,"local":send,"first_subsequent_sample":after,"endpoint":h["target"],"original_credit":hud::credits(),"subjectivity":"not_determined"}),
    )
}
fn original_outbox(
    db: &mut Store,
    s: Scope,
    n: u64,
    h: &Value,
    source: &Value,
) -> Result<Vec<String>> {
    let mut rows = db.outbox(s, None)?;
    rows.retain(|r| r.revision <= n as i64 + 1);
    if let Some(op) = rows.first() {
        // Outbox IDs alone do not bind the original committed payload to the immutable decision frame.
        let mut facts =
            postgres::Client::connect(&std::env::var("EMO_DATABASE_URL")?, postgres::NoTls)?;
        let original=facts.query_one("SELECT o.payload,c.claimed_epoch,a.actuator_boot,a.actuator_pid FROM emo_store.outbound_messages o LEFT JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id) LEFT JOIN emo_store.dispatch_admissions a USING(agent_id,branch_id,message_id) WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3",&[&s.agent_id,&s.branch_id,&op.id])?;
        let payload: Vec<u8> = original.get(0);
        let claimed: Option<i64> = original.get(1);
        ensure!(
            payload == serde_json::to_vec(&h["opened_operation"])?
                && claimed
                    == if op.delivery == Delivery::Pending {
                        None
                    } else {
                        Some(1)
                    }
                && (h["sent"] != 1 || claimed == Some(1)),
            "original outbox payload or claiming epoch differs"
        );
        let boot: Option<String> = original.get(2);
        let pid: Option<i32> = original.get(3);
        if h["sent"] == 1 || pid.is_some() {
            let player = source["session"]
                .as_str()
                .and_then(|s| s.strip_prefix("azalea."))
                .and_then(|s| s.split_once('.'))
                .and_then(|(pid, _)| pid.parse::<i32>().ok())
                .filter(|pid| *pid > 0);
            ensure!(
                claimed == Some(1)
                    && pid.is_some()
                    && pid == player
                    && boot.as_deref().is_some_and(|s| source["host_boot"] == s),
                "physical enqueue admission belongs to a different player or boot"
            );
        }
    }
    let deliveries = rows
        .iter()
        .map(|r| format!("{:?}", r.delivery))
        .collect::<Vec<_>>();
    ensure!(
        rows.len() == usize::from(h["opened_operation"].is_object())
            && rows.iter().all(|r| r.id == "meal.605"
                && r.revision == 606
                && r.committed_epoch == 1
                && r.delivery != Delivery::Confirmed
                && r.evidence.is_none())
            && (case::arm(s.branch_id)? != "full" || (rows.is_empty() && h["sent"] == 0)),
        "wrong action reservation or control send"
    );
    Ok(deliveries)
}
pub(super) fn recompute(
    worker: &Path,
    ck: &Path,
    branch: &str,
    from: u64,
    output: &Path,
) -> Result<Value> {
    let s = state::scope(branch)?;
    let mut db = state::db()?;
    let e = extent(&mut db, s)?;
    ensure!(
        from <= e.n && !output.exists(),
        "invalid checkpoint or existing re-experiment"
    );
    // Even a rerun starting at the head must validate the original durable chronology.
    inspect_extent(&mut db, s, &e)?;
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let id = format!(
        "decision-reexperiment-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    let mut numeric = Numeric::load(worker, ck)?;
    ensure!(
        e.birth["identity"] == numeric.ready["identity"]
            && e.birth["snapshot"] == numeric.ready["zero"]
            && e.birth["tools"]["worker"] == digest(worker)?,
        "different model, numerical binary or zero state"
    );
    let (_, at) = frame(&mut db, s, from + 1)?;
    let mut history = at["history"].clone();
    let mut last = at["snapshot_sha256"].clone();
    decision_worker::restore(&mut numeric, from, &at)?;
    for t in from + 1..=e.n {
        let (v, raw, _, _) = input(&mut db, s, t)?;
        let val = state::step(&mut numeric, &history, &raw, branch, t)?;
        ensure!(
            v["snapshot"] == val.state["snapshot"] && v["history"] == val.history,
            "different recurrence/selection/action or target at {t}"
        );
        last = v["snapshot_sha256"].clone();
        history = val.history;
    }
    numeric.shutdown()?;

    let result = json!({"experiment":id,"source":branch,"source_revision":e.n+1+u64::from(e.terminal.is_some()),"from":from,"through":e.n,"checked":e.n-from,"final_snapshot":last,"decisions":history["decisions"],"new_actions":0,"new_credit":0});
    let mut f = File::options()
        .create_new(true)
        .write(true)
        .open(output.join("result.json"))?;
    serde_json::to_writer(&mut f, &result)?;
    f.sync_all()?;
    File::open(output)?.sync_all()?;
    Ok(result)
}
