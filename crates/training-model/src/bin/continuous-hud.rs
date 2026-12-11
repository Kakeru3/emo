//! Durable same-host follow, historical inspection, and separate CPU replay.
#[path = "continuous-hud/experiment.rs"]
mod experiment;
use emo_training_model::bounded::continuous::{
    REG, REGISTRATION, Resident, Sample, Snapshot, TICKS,
};
use persistence::{Commit, Scope, Source, Store, Writer, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    io::{BufRead, Write},
    path::Path,
    time::Instant,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn ms() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
}
fn scope(name: &str) -> Result<Scope<'_>> {
    if !name.starts_with("continuous-hud-") || name.len() > 90 {
        return Err("invalid private branch".into());
    }
    Ok(Scope {
        agent_id: "HudResident",
        branch_id: name,
    })
}
fn store() -> Result<Store> {
    Ok(Store::connect(&env::var("EMO_DATABASE_URL")?)?)
}
fn commit(
    db: &mut Store,
    w: Writer,
    rev: i64,
    id: &str,
    v: &Value,
    inputs: &[&str],
) -> Result<usize> {
    let bytes = serde_json::to_vec(v)?;
    db.commit(
        w,
        Commit {
            id,
            expected_revision: rev,
            state: &bytes,
            digest: digest(&bytes),
            inputs,
            messages: &[],
        },
    )?;
    Ok(bytes.len())
}
fn read(db: &mut Store, s: Scope, rev: i64) -> Result<(persistence::Frame, Value)> {
    let f = db
        .frame(s, Some(rev))?
        .ok_or("missing requested immutable frame")?;
    if f.revision != rev || !f.message_ids.is_empty() {
        return Err("unexpected world intent or wrong revision".into());
    }
    let v = serde_json::from_slice(&f.state)?;
    Ok((f, v))
}
fn raw_snapshot(v: &Value) -> Result<&str> {
    let raw = v["snapshot"].as_str().ok_or("missing state")?;
    if v["snapshot_sha256"] != cycle_encoder::sha(raw.as_bytes()) {
        return Err("snapshot digest mismatch".into());
    }
    Ok(raw)
}
#[derive(Default, Serialize, Deserialize)]
struct Stats {
    samples: u64,
    new_hud_carriers: u64,
    held_only_samples: u64,
    equal_watermarks: u64,
    input_bytes: u64,
    state_bytes: u64,
    maximum_capture_lateness_ms: u64,
    maximum_queue_ms: u64,
    maximum_forward_ms: u64,
    maximum_db_ack_ms: u64,
    minimum_food: Option<u32>,
    maximum_food: Option<u32>,
    last_watermark: Option<u64>,
    origin_ms: Option<u64>,
    last_capture_ms: Option<u64>,
}
fn follow(path: &Path, name: &str) -> Result<()> {
    let mut resident = Resident::load(path)?;
    let mut db = store()?;
    db.init()?;
    let s = scope(name)?;
    if db.frame(s, None)?.is_some() {
        return Err("new capture requires unused scope".into());
    }
    let w = db.acquire(s)?;
    if w.epoch != 1 {
        return Err("expected a new capture scope".into());
    }
    let zero = resident.zero()?;
    let birth = json!({"format":"continuous.hud.birth.v1","scope":name,"writer_epoch":w.epoch,"identity":resident.identity,"registration":REGISTRATION,"snapshot_sha256":cycle_encoder::sha(zero.as_bytes()),"snapshot":zero});
    commit(&mut db, w, 0, "birth", &birth, &[])?;
    eprintln!("continuous model ready epoch={}", w.epoch);
    std::io::stderr().flush()?;
    let mut previous_ack = ms();
    let mut stats = Stats::default();
    let mut rev = 1;
    let mut lines = std::io::stdin().lock().lines();
    let mut attempted = None;
    let measurement = (|| -> Result<()> {
        for tick in 1..=TICKS {
            let line = lines
                .next()
                .ok_or("ordinary player disconnected before final tick")??;
            let received = ms();
            attempted = Some(json!({"tick":tick,"received_ms":received,"raw":line}));
            let value: Value = serde_json::from_str(&line)?;
            if let Some(reason) = value["capture_stopped"].as_str() {
                return Err(format!("ordinary capture stopped: {reason}").into());
            }
            let capture: Sample = serde_json::from_value(value)?;
            if capture.tick != tick
                || received
                    .checked_sub(capture.capture_ms)
                    .is_none_or(|d| d > 500)
            {
                return Err("source tick or measured input backlog exceeded bound".into());
            }
            let source = Source {
                world_id: name,
                world_epoch: 1,
                world_boot_id: &cycle_encoder::sha(capture.world_incarnation.as_bytes()),
                source_id: "ordinary.hud.samples",
                source_boot_id: &capture.session,
                source_seq: tick as i64,
            };
            db.ingest(w, &capture.sample_id, source, line.as_bytes())?;
            let started = ms();
            let raw = resident.advance(capture.clone(), name, w.epoch, line.as_bytes())?;
            let calculated = ms();
            let input_hash = cycle_encoder::sha(line.as_bytes());
            let frame = json!({"format":"continuous.hud.step.v1","scope":name,"tick":tick,"source_id":capture.sample_id,"source_sha256":input_hash,
              "previous_commit_ack_ms":previous_ack,"capture_ms":capture.capture_ms,"read_ms":received,"model_started_ms":started,"model_finished_ms":calculated,
              "snapshot_sha256":cycle_encoder::sha(raw.as_bytes()),"snapshot":raw});
            let submit = ms();
            let n = commit(
                &mut db,
                w,
                rev,
                &format!("step.{tick}"),
                &frame,
                &[&capture.sample_id],
            )?;
            rev += 1;
            previous_ack = ms();
            stats.samples = tick;
            stats.input_bytes += line.len() as u64;
            stats.state_bytes += n as u64;
            stats.maximum_capture_lateness_ms = stats
                .maximum_capture_lateness_ms
                .max(capture.capture_ms - capture.origin_ms - tick * 100);
            stats.maximum_queue_ms = stats.maximum_queue_ms.max(received - capture.capture_ms);
            stats.maximum_forward_ms = stats.maximum_forward_ms.max(calculated - started);
            stats.maximum_db_ack_ms = stats.maximum_db_ack_ms.max(previous_ack - submit);
            stats.new_hud_carriers += capture.new_carriers.len() as u64;
            stats.held_only_samples += u64::from(capture.new_carriers.is_empty());
            stats.equal_watermarks += u64::from(stats.last_watermark == Some(capture.watermark));
            stats.minimum_food = Some(
                stats
                    .minimum_food
                    .unwrap_or(u32::MAX)
                    .min(capture.carrier.3),
            );
            stats.maximum_food = Some(stats.maximum_food.unwrap_or(0).max(capture.carrier.3));
            stats.last_watermark = Some(capture.watermark);
            stats.origin_ms = Some(capture.origin_ms);
            stats.last_capture_ms = Some(capture.capture_ms);
            attempted = None;
        }
        let terminal: Value =
            serde_json::from_str(&lines.next().ok_or("capture did not finish normally")??)?;
        if terminal["capture_finished"] != TICKS
            || terminal["origin_ms"].as_u64() != stats.origin_ms
        {
            return Err("invalid capture end".into());
        }
        Ok(())
    })();
    let termination = json!({"format":"continuous.hud.end.v1","scope":name,"completed":measurement.is_ok(),"error":measurement.as_ref().err().map(ToString::to_string),"unapplied":attempted,"stats":stats,
      "last_commit_ack_ms":previous_ack,"model_action_count":0,"credit_count":0,"unqualified":true});
    commit(&mut db, w, rev, "end", &termination, &[])?;
    println!("{termination}");
    measurement
}
/// Pin a single committed high-water mark. Later writes to a living scope cannot extend this run.
struct Extent {
    through: u64,
    head: persistence::Frame,
    terminal: Value,
}
fn extent(db: &mut Store, scope: Scope) -> Result<Extent> {
    let head = db.frame(scope, None)?.ok_or("no captured history")?;
    extent_from(head, scope)
}
fn extent_from(head: persistence::Frame, scope: Scope) -> Result<Extent> {
    let v: Value = serde_json::from_slice(&head.state)?;
    if !head.message_ids.is_empty() || v["scope"] != scope.branch_id {
        return Err("wrong physical scope or unexpected world intent".into());
    }
    let (through, terminal) = if head.commit_id == "end" {
        let n = v["stats"]["samples"]
            .as_u64()
            .ok_or("missing sample count")?;
        if n > TICKS
            || head.revision != n as i64 + 2
            || v["format"] != "continuous.hud.end.v1"
            || !head.inputs.is_empty()
            || !v["completed"].is_boolean()
            || (v["completed"] == true && n != TICKS)
        {
            return Err("incorrect terminal body or revision".into());
        }
        (n, v)
    } else {
        let n = u64::try_from(head.revision)?
            .checked_sub(1)
            .ok_or("invalid open capture revision")?;
        if n > TICKS
            || (n == 0
                && (head.commit_id != "birth"
                    || v["format"] != "continuous.hud.birth.v1"
                    || !head.inputs.is_empty()))
            || (n > 0
                && (head.commit_id != format!("step.{n}")
                    || v["format"] != "continuous.hud.step.v1"
                    || v["tick"] != n
                    || head.inputs != [format!("hud.{n}")]))
        {
            return Err("invalid open capture head".into());
        }
        raw_snapshot(&v)?;
        (
            n,
            json!({"status":"open_prefix","samples":n,"scope":scope.branch_id,"completed":false}),
        )
    };
    Ok(Extent {
        through,
        head,
        terminal,
    })
}
fn distribution(mut data: Vec<u64>) -> Value {
    data.sort_unstable();
    if data.is_empty() {
        return Value::Null;
    }
    let q = |n: usize| data[(data.len() * n).div_ceil(100) - 1];
    json!({"n":data.len(),"min":data[0],"p50":q(50),"p95":q(95),"p99":q(99),"max":data.last()})
}
fn capture_intervals(db: &mut Store, s: Scope, n: i64) -> Result<Value> {
    let mut wake = vec![];
    let mut lock = vec![];
    let mut read = vec![];
    let mut ages = vec![];
    for t in 1..=n {
        let raw = db.input(s, &format!("hud.{t}"))?.ok_or("missing sample")?;
        let sample: Sample = serde_json::from_slice(&raw)?;
        ages.push(
            sample
                .capture_ms
                .checked_sub(sample.carrier.1)
                .ok_or("future carrier")?,
        );
        if let Some(timing) = &sample.timing {
            let actual = timing["wake_ms"]
                .as_u64()
                .ok_or("timer timestamp missing")?;
            let held = timing["ecs_acquired_ms"]
                .as_u64()
                .ok_or("ECS timestamp missing")?;
            wake.push(
                actual
                    .checked_sub(sample.origin_ms + 100 * sample.tick)
                    .ok_or("early wake")?,
            );
            lock.push(held.checked_sub(actual).ok_or("invalid ECS clock")?);
            read.push(
                sample
                    .capture_ms
                    .checked_sub(held)
                    .ok_or("invalid sample clock")?,
            );
        }
    }
    Ok(
        json!({"timer_wake_lateness_ms":distribution(wake),"ecs_acquire_wait_ms":distribution(lock),"locked_sample_ms":distribution(read),"absolute_carrier_age_ms":distribution(ages)}),
    )
}
fn inspect(name: &str) -> Result<()> {
    let mut db = store()?;
    let s = scope(name)?;
    let extent = extent(&mut db, s)?;
    let n = extent.through as i64;
    let end = extent.terminal;
    let (_, birth) = read(&mut db, s, 1)?;
    let mut milestones = vec![];
    for tick in [0, 300, 307, 599, 600, n]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
    {
        if tick > n {
            continue;
        }
        let (f, v) = read(&mut db, s, tick + 1)?;
        let raw = raw_snapshot(&v)?;
        let snap: Snapshot = serde_json::from_str(raw)?;
        let groups = snap.forward.h.each_ref().map(|a| {
            cycle_encoder::sha(&a.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>())
        });
        let pools = serde_json::to_value(&snap.forward.pools)?;
        milestones.push(json!({"revision":f.revision,"tick":tick,"updates":snap.group_updates,"clocks_ms":snap.logical_last_update_ms,"z_sha256":groups,
            "pending_pool_counts":[pools[0]["counts"],pools[1]["counts"]],"source_chain":snap.source_chain,"snapshot_sha256":v["snapshot_sha256"]}));
    }
    println!(
        "{}",
        json!({"scope":name,"mode":"historical_stored","identity":birth["identity"],"milestones":milestones,"terminal":end,"capture_intervals":capture_intervals(&mut db,s,n)?})
    );
    Ok(())
}
fn step_input(db: &mut Store, scope: Scope, epoch: i64, tick: u64) -> Result<(Value, Vec<u8>)> {
    let (f, v) = read(db, scope, tick as i64 + 1)?;
    let id = format!("hud.{tick}");
    let raw = db.input(scope, &id)?.ok_or("missing original HUD sample")?;
    if f.inputs != [id.as_str()]
        || f.writer_epoch != epoch
        || f.commit_id != format!("step.{tick}")
        || v["format"] != "continuous.hud.step.v1"
        || v["tick"] != tick
        || v["source_id"] != id
        || v["scope"] != scope.branch_id
        || v["source_sha256"] != cycle_encoder::sha(&raw)
    {
        return Err("immutable capture lineage diverged".into());
    }
    raw_snapshot(&v)?;
    Ok((v, raw))
}
fn replay(path: &Path, name: &str, from: u64) -> Result<()> {
    let mut db = store()?;
    let s = scope(name)?;
    let extent = extent(&mut db, s)?;
    if from > extent.through {
        return Err("checkpoint beyond observed prefix".into());
    }
    let (birth_frame, birth) = read(&mut db, s, 1)?;
    if birth_frame.commit_id != "birth"
        || !birth_frame.inputs.is_empty()
        || birth_frame.writer_epoch != extent.head.writer_epoch
        || birth["format"] != "continuous.hud.birth.v1"
    {
        return Err("incorrect physical birth or epoch".into());
    }
    let experiment = experiment::Experiment::begin()?;
    let request = json!({"format":"continuous.hud.reexperiment.v1","reexperiment_id":experiment.id,
        "source_scope":name,"source_agent":s.agent_id,"source_revision":extent.head.revision,
        "source_commit":extent.head.commit_id,"source_state_sha256":cycle_encoder::sha(&extent.head.state),
        "source_writer_epoch":birth_frame.writer_epoch,"source_complete":extent.terminal["completed"],
        "source_birth_sha256":cycle_encoder::sha(&birth_frame.state),"source_identity":birth["identity"],
        "restored_tick":from,"through_tick":extent.through,"runner_sha256":cycle_encoder::sha(&std::fs::read(env::current_exe()?)?)});
    experiment.publish("request.json", &request)?;
    let measured = compare(path, &mut db, s, &birth_frame, &birth, from, extent.through);
    let mut result = match measured {
        Ok(v) => v,
        Err(e) => {
            experiment.publish(
                "failed.json",
                &json!({"reexperiment_id":experiment.id,"error":e.to_string()}),
            )?;
            return Err(format!("{}: {e}", experiment.directory.display()).into());
        }
    };
    result["reexperiment_id"] = json!(experiment.id);
    result["source_scope"] = json!(name);
    result["source_revision"] = json!(extent.head.revision);
    result["source_complete"] = extent.terminal["completed"].clone();
    result["request_sha256"] = json!(cycle_encoder::sha(&std::fs::read(
        experiment.directory.join("request.json")
    )?));
    result["experiment_dir"] = json!(experiment.directory);
    experiment.publish("result.json", &result)?;
    println!("{result}");
    Ok(())
}
fn compare(
    path: &Path,
    db: &mut Store,
    s: Scope,
    birth_frame: &persistence::Frame,
    birth: &Value,
    from: u64,
    n: u64,
) -> Result<Value> {
    let name = s.branch_id;
    let mut resident = Resident::load(path)?;
    if birth["registration"] != REGISTRATION
        || birth["identity"] != resident.identity
        || birth["scope"] != name
        || birth["writer_epoch"] != birth_frame.writer_epoch
        || birth["identity"]["registration"] != REG
        || raw_snapshot(birth)? != resident.zero()?
    {
        return Err("different origin/model/zero state".into());
    }
    let (_, at) = read(db, s, from as i64 + 1)?;
    let restored = raw_snapshot(&at)?;
    if from > 0 {
        let mut prefix_chain = REG.to_owned();
        let mut prev = None;
        for tick in 1..=from {
            let (_, input) = step_input(db, s, birth_frame.writer_epoch, tick)?;
            let sample: Sample = serde_json::from_slice(&input)?;
            sample.validate(name, birth_frame.writer_epoch, prev.as_ref())?;
            prefix_chain = cycle_encoder::digest(&(&prefix_chain, cycle_encoder::sha(&input)));
            prev = Some(sample);
        }
        let saved: Snapshot = serde_json::from_str(restored)?;
        if saved.previous != prev || saved.source_chain != prefix_chain {
            return Err("checkpoint is not bound to this exact observed prefix".into());
        }
    }
    resident.restore(restored, from)?;
    let elapsed = Instant::now();
    let mut count = 0;
    let mut last = at["snapshot_sha256"].clone();
    for tick in from + 1..=n {
        let (v, raw) = step_input(db, s, birth_frame.writer_epoch, tick)?;
        let sample: Sample = serde_json::from_slice(&raw)?;
        let recomputed = resident.advance(sample, name, birth_frame.writer_epoch, &raw)?;
        if raw_snapshot(&v)? != recomputed {
            return Err(format!("all-state comparison failed at tick {tick}").into());
        }
        last = v["snapshot_sha256"].clone();
        count += 1;
    }
    Ok(
        json!({"scope":name,"mode":"recorded_input_cpu_recomputation","restored_tick":from,"through_tick":n,"verified_steps":count,
        "checkpoint_roundtrip_equal":true,"all_f32_and_clocks_equal":count > 0,"final_snapshot":last,"elapsed_ms":elapsed.elapsed().as_millis() as u64,"world_commands":0,"new_durable_revisions":0}),
    )
}
fn verify(path: &Path, name: &str) -> Result<()> {
    let exe = env::current_exe()?;
    let run = |args: &[&str]| -> Result<Value> {
        let o = std::process::Command::new(&exe).args(args).output()?;
        if !o.status.success() {
            return Err(String::from_utf8_lossy(&o.stderr).into_owned().into());
        }
        Ok(serde_json::from_slice(&o.stdout)?)
    };
    let inspected = run(&["inspect", name])?;
    if inspected["terminal"]["completed"] != true
        || inspected["terminal"]["stats"]["samples"] != TICKS
    {
        return Err("an incomplete physical prefix cannot meet the 620-cycle study".into());
    }
    let milestones = inspected["milestones"]
        .as_array()
        .ok_or("missing stored group states")?;
    let at = |t: u64| {
        milestones
            .iter()
            .find(|v| v["tick"] == t)
            .ok_or("missing registered boundary")
    };
    if at(0)?["z_sha256"][2] != at(599)?["z_sha256"][2]
        || at(600)?["z_sha256"][2] == at(599)?["z_sha256"][2]
        || at(620)?["z_sha256"][2] != at(600)?["z_sha256"][2]
        || at(307)?["pending_pool_counts"] != json!([[3, 2, 2, 0], [150, 150, 7, 0]])
    {
        return Err(
            "first slow transition or checkpoint support differs from the registered clocks".into(),
        );
    }
    let path = path.to_str().ok_or("invalid checkpoint path")?;
    let zero = run(&["recompute", path, name, "0"])?;
    let mid = run(&["recompute", path, name, "307"])?;
    if zero["reexperiment_id"].as_str().is_none()
        || mid["reexperiment_id"].as_str().is_none()
        || zero["reexperiment_id"] == mid["reexperiment_id"]
        || zero["source_scope"] != name
        || mid["source_scope"] != name
        || zero["source_revision"] != mid["source_revision"]
        || zero["source_complete"] != true
        || mid["source_complete"] != true
        || zero["final_snapshot"] != mid["final_snapshot"]
        || zero["final_snapshot"] != at(TICKS)?["snapshot_sha256"]
    {
        return Err("cold paths disagree".into());
    }
    println!(
        "{}",
        json!({"historical":inspected,"turbo_from_zero":zero,"restored_midwindow":mid})
    );
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(){
        ["follow",checkpoint,branch]=>follow(Path::new(checkpoint),branch),
        ["inspect",branch]=>inspect(branch),
        ["verify",checkpoint,branch]=>verify(Path::new(checkpoint),branch),
        ["recompute",checkpoint,branch,from]=>replay(Path::new(checkpoint),branch,from.parse()?),
        _=>Err("continuous-hud follow CHECKPOINT NEW_SCOPE | inspect SCOPE | recompute CHECKPOINT SCOPE FROM_TICK".into())
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    fn frame(revision: i64, id: &str, value: Value, inputs: Vec<String>) -> persistence::Frame {
        let state = serde_json::to_vec(&value).unwrap();
        persistence::Frame {
            revision,
            commit_id: id.into(),
            writer_epoch: 1,
            digest: digest(&state),
            state,
            inputs,
            message_ids: vec![],
        }
    }
    #[test]
    fn current_revision_needs_a_real_matching_step_and_its_input() {
        let scope = scope("continuous-hud-regression").unwrap();
        let step = json!({"format":"continuous.hud.step.v1","tick":318,"scope":scope.branch_id,
                "snapshot":"recorded","snapshot_sha256":cycle_encoder::sha(b"recorded")});
        let valid = || frame(319, "step.318", step.clone(), vec!["hud.318".into()]);
        let view = extent_from(valid(), scope).unwrap();
        assert_eq!(view.through, 318);
        assert_eq!(view.terminal["completed"], false);
        let mut missing = valid();
        missing.inputs.clear();
        assert!(extent_from(missing, scope).is_err());
        let mut wrong_commit = valid();
        wrong_commit.commit_id = "step.317".into();
        assert!(extent_from(wrong_commit, scope).is_err());
        let mut unexpected_action = valid();
        unexpected_action.message_ids.push("intent.1".into());
        assert!(extent_from(unexpected_action, scope).is_err());
        let mut corrupt = step;
        corrupt["snapshot"] = json!("different bytes");
        assert!(
            extent_from(
                frame(319, "step.318", corrupt, vec!["hud.318".into()]),
                scope
            )
            .is_err()
        );
    }
    #[test]
    fn terminal_marker_and_observed_extent_must_agree() {
        let scope = scope("continuous-hud-regression").unwrap();
        let mut end = json!({"format":"continuous.hud.end.v1","scope":scope.branch_id,"stats":{"samples":318},"completed":false});
        assert!(extent_from(frame(320, "end", end.clone(), vec![]), scope).is_ok());
        end["completed"] = json!(true);
        assert!(extent_from(frame(320, "end", end.clone(), vec![]), scope).is_err());
        end["stats"]["samples"] = json!(TICKS);
        assert!(extent_from(frame(320, "end", end.clone(), vec![]), scope).is_err());
        assert!(extent_from(frame(TICKS as i64 + 2, "end", end, vec![]), scope).is_ok());
    }
}
