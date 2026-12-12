use super::*;
fn forward(a: &SavedForward, b: &SavedForward) -> Result<Value, String> {
    let mut groups = vec![];
    for (i, (x, y)) in a.h.iter().zip(&b.h).enumerate() {
        let mut delta = Drift::default();
        delta.add(&format!("hidden.{i}"), x.iter().copied(), y.iter().copied())?;
        groups.push(delta.report());
    }
    let mut pools = vec![];
    for (i, (x, y)) in a.pools.iter().zip(&b.pools).enumerate() {
        let mut delta = Drift::default();
        for (name, x, y) in [
            ("sum", &x.sum, &y.sum),
            ("max", &x.max, &y.max),
            ("last", &x.last, &y.last),
        ] {
            delta.add(name, x.iter().copied(), y.iter().copied())?;
        }
        for (j, (x, y)) in x.quarter.iter().zip(&y.quarter).enumerate() {
            delta.add(
                &format!("quarter.{j}"),
                x.iter().copied(),
                y.iter().copied(),
            )?;
        }
        let counts = x.count == y.count
            && x.counts == y.counts
            && x.period == y.period
            && x.width == y.width;
        pools.push(json!({"pool":i,"values":delta.report(),"clocks_equal":counts,"exact":delta.exact() && counts}));
    }
    Ok(
        json!({"exact":groups.iter().chain(&pools).all(|v|v["exact"]==true),"hidden":groups,"pools":pools}),
    )
}
pub fn compare(left: &Path, right: &Path) -> Result<Value, String> {
    let mid = left.join("t400");
    let p = left.join("t600");
    let q = right.join("t600");
    let m = read(&mid, 400)?;
    let a = read(&p, 600)?;
    let b = read(&q, 600)?;
    let start = hash(&mid)?;
    if a.immediate_parent != start
        || b.immediate_parent != start
        || m.after != a.before
        || a.before != b.before
        || m.device != a.device
        || a.device != b.device
        || m.invocation != a.invocation
        || a.invocation == b.invocation
        || m.pid != a.pid
        || a.pid == b.pid
        || a.continuation != "start"
        || b.continuation != "resume"
    {
        return Err(
            "comparison requires uninterrupted and fresh processes from the same GPU400".into(),
        );
    }
    let weights =
        Pack::read(&p.join(FILES[0]), false)?.compare(&Pack::read(&q.join(FILES[0]), false)?)?;
    let adam =
        Pack::read(&p.join(FILES[1]), true)?.compare(&Pack::read(&q.join(FILES[1]), true)?)?;
    let fw = forward(&get(&p.join(FILES[2]))?, &get(&q.join(FILES[2]))?)?;
    let source = a.after.source == b.after.source;
    let loss = a.update.loss.map(f32::to_bits) == b.update.loss.map(f32::to_bits);
    let exact = weights["exact"] == true
        && adam["exact"] == true
        && fw["exact"] == true
        && source
        && loss
        && a.after == b.after;
    Ok(
        json!({"comparison":"same_device_exact","same_device_exact":exact,"device":a.device,"fork_manifest_sha256":start,
      "original_pid":a.pid,"resume_pid":b.pid,"weights":weights,"adam_w":adam,"forward":fw,"source_equal":source,"loss_bits_equal":loss,
      "losses":[a.update.loss,b.update.loss],"observed_counts":a.update.counts,"model_qualification":"NOT_QUALIFIED"}),
    )
}
