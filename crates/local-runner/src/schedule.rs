use crate::{Result, state::Life};
use persistence::Store;
use reference_run::Run;
use serde_json::{Value, json};
pub fn request(life: &Life, n: i64) -> String {
    format!("local.{}.{n:04}", life.run_id)
}
fn revision(frame: &Value) -> Result<i64> {
    Ok(frame["snapshot"]["revision"]
        .as_i64()
        .ok_or("missing reference revision")?)
}
pub fn validate(life: &Life, frame: &Value) -> Result<i64> {
    let r = revision(frame)?;
    let n = i64::from(life.spec.total_steps);
    if !(1..=1 + 2 * n).contains(&r) {
        return Err("head exceeds saved runner budget".into());
    }
    let expected = match r {
        1 => "reference.init".into(),
        r if r % 2 == 0 => format!("select.{}", request(life, r / 2)),
        r => format!("settle.{}", request(life, (r - 1) / 2)),
    };
    let snap = &frame["snapshot"];
    if frame["commit_id"] != expected
        || snap["agent"] != life.spec.agent
        || snap["branch"] != life.spec.branch
        || snap["mode"] != "REFERENCE_ONLY"
        || (r > 1 && snap["request"] != request(life, r / 2))
        || (r % 2 == 0) != snap["open"].is_object()
    {
        return Err("foreign request or revision in runner history".into());
    }
    Ok(r)
}
pub fn prefix(run: &mut Run, life: &Life) -> Result<Value> {
    let scope = life.spec.scope();
    let head = run.inspect(scope, None)?;
    let last = validate(life, &head)?;
    for r in 1..=last {
        let frame = run.inspect(scope, Some(r))?;
        validate(life, &frame)?;
        let recomputed = run.recompute(scope, r)?;
        if recomputed["matches"] != true || frame["frame_sha256"] != recomputed["recomputed_sha256"]
        {
            return Err("reference history digest mismatch".into());
        }
    }
    Ok(head)
}
pub fn summary(store: &mut Store, life: &Life, frame: &Value) -> Result<Value> {
    let r = validate(life, frame)?;
    let complete = (r - 1) / 2;
    let next = request(life, complete + 1);
    let open = &frame["snapshot"]["open"];
    let mut pending = Vec::new();
    for (_, id) in store.pending_inputs(life.spec.scope())? {
        let expected = if open.is_null() {
            format!("scene.{next}")
        } else {
            format!("result.{next}")
        };
        if id != expected || complete >= i64::from(life.spec.total_steps) {
            return Err("unexpected pending source input".into());
        }
        pending.push(id);
    }
    let unresolved = !open.is_null() || !pending.is_empty();
    let phase = if unresolved {
        "unresolved"
    } else if complete == i64::from(life.spec.total_steps) {
        "completed"
    } else {
        "ready"
    };
    Ok(
        json!({"phase":phase,"accepted_revision":r,"accepted_frames":r,"completed_steps":complete,"frame_sha256":frame["frame_sha256"],
        "reference_phase":frame["snapshot"]["phase"],"sim_ms":frame["snapshot"]["sim_ms"],"outstanding_request":unresolved.then_some(next),
        "outstanding_intent":open,"dispatch":frame["dispatch_at_read_time"],"pending_inputs":pending}),
    )
}
