//! The outer layer exercises the original receipts separately. Here a
//! test-only memory copy, including any replaced outer pins, is presented
//! to the very same inner validator called by each restore operation.
use super::*;

pub(in crate::resident::cohort::stages) fn negatives(
    registry: &Registry,
    grant: &Grant,
    files: &Files,
    summary: &Summary,
    previous: Option<&Summary>,
    prior_files: Option<&Files>,
) -> Result<Vec<String>> {
    let start = usage();
    if !matches!(grant.step, Step::Fast1 | Step::Fast)
        || previous.is_some() != prior_files.is_some()
    {
        return Err("wrong negative fixture".into());
    }
    let mut cases = Vec::new();
    let mut reject = |name: &str, why: &str, f: &Files, s: &Summary| -> Result<()> {
        match restore(registry, grant, f, s, previous) {
            Err(e) if e == why => {
                cases.push(format!("{}-{name}", grant.step.key()));
                Ok(())
            }
            Err(e) => Err(format!("{name} failed at wrong check: {e}")),
            Ok(_) => Err(format!("accepted {name}")),
        }
    };

    let mut s = summary.clone();
    s.binding = sha(b"different publication");
    reject("publication", "different publication", files, &s)?;
    s = summary.clone();
    s.window.loss_bits = f32::INFINITY.to_bits();
    reject("nonfinite-loss", "invalid loss", files, &s)?;
    s.window.loss_bits = (-1_f32).to_bits();
    reject("negative-loss", "invalid loss", files, &s)?;
    s.window.loss_bits = summary.window.loss_bits ^ 1;
    reject("finite-loss", "source binding", files, &s)?;
    s = summary.clone();
    s.window.optimizer_step = false;
    reject("step", "update clock", files, &s)?;
    s = summary.clone();
    s.window.teachers.support.denominators[0] += 1;
    reject("denominator", "mask denominators", files, &s)?;
    s = summary.clone();
    s.window.teachers.support.observed[0][0] = 201;
    reject("mask", "excess mask", files, &s)?;

    let mut copy = files.clone();
    let source: Source = decode(payload(files, "source.json")?)?;
    let mut bad = source.clone();
    bad.teacher_role = "observe".into();
    copy.insert("source.json".into(), encode(&bad)?);
    reject("role", "source binding", &copy, summary)?;
    bad = source.clone();
    bad.position.ahead[4] -= 1;
    copy.insert("source.json".into(), encode(&bad)?);
    reject("horizon", "source clocks", &copy, summary)?;
    bad = source.clone();
    bad.position.next = None;
    copy.insert("source.json".into(), encode(&bad)?);
    reject("next", "source clocks", &copy, summary)?;
    bad = source.clone();
    bad.position.chain = sha(b"other chain");
    copy.insert("source.json".into(), encode(&bad)?);
    reject("chain", "row position", &copy, summary)?;
    bad = source.clone();
    bad.position.observe_state = sha(b"other world");
    copy.insert("source.json".into(), encode(&bad)?);
    reject("state", "source binding", &copy, summary)?;

    let point = format!("train-{}.json", grant.step.first());
    copy.insert("source.json".into(), encode(&source)?);
    let saved = copy
        .insert(point.clone(), encode(&json!({"prior":[] }))?)
        .ok_or("missing point")?;
    reject("training-point", "training evidence set", &copy, summary)?;
    copy.insert(point, saved);

    s = summary.clone();
    s.window
        .pool_history
        .last_mut()
        .ok_or("empty pool history")?
        .inputs
        .first += 1;
    copy.insert("source.json".into(), encode(&Source::for_window(&s)?)?);
    reject("pool-history", "forward digest or pool history", &copy, &s)?;
    copy.insert("source.json".into(), encode(&source)?);
    let frame: Frame = decode(payload(files, "forward.json")?)?;
    let mut bad = frame.clone();
    bad.h[2][0] = 1_f32.to_bits();
    copy.insert("forward.json".into(), encode(&bad)?);
    reject("early-slow", "hidden before first update", &copy, summary)?;
    bad = frame.clone();
    bad.pools[1].counts[0] -= 1;
    bad.pools[1].counts[1] += 1;
    copy.insert("forward.json".into(), encode(&bad)?);
    reject("quarters", "bad pool state", &copy, summary)?;
    bad = frame.clone();
    bad.pools[1].quarter[3][0] = 1;
    copy.insert("forward.json".into(), encode(&bad)?);
    reject("unwritten-quarter", "unwritten pool values", &copy, summary)?;
    bad = frame.clone();
    bad.h[0][0] = f32::NAN.to_bits();
    copy.insert("forward.json".into(), encode(&bad)?);
    reject("nonfinite-hidden", "bad hidden state", &copy, summary)?;
    bad = frame.clone();
    bad.h[0][0] ^= 1;
    copy.insert("forward.json".into(), encode(&bad)?);
    reject(
        "finite-hidden",
        "forward digest or pool history",
        &copy,
        summary,
    )?;
    if let Some(earlier) = prior_files {
        copy.insert("forward.json".into(), encode(&frame)?);
        copy.insert(
            "source.json".into(),
            payload(earlier, "source.json")?.to_vec(),
        );
        reject("old-source", "source clocks", &copy, summary)?;
        copy.insert("source.json".into(), encode(&source)?);
        copy.insert("adam.bpk".into(), payload(earlier, "adam.bpk")?.to_vec());
        reject("old-optimizer", "AdamW momentum.time", &copy, summary)?;
        copy.insert("model.bpk".into(), payload(earlier, "model.bpk")?.to_vec());
        // Isolate each replacement. No optimizer discrepancy may hide a
        // failure to reject a model with the correct IDs but old values.
        copy.insert("adam.bpk".into(), payload(files, "adam.bpk")?.to_vec());
        reject("old-model", "wrong model IDs or values", &copy, summary)?;
    }
    if usage() != start || cases.len() != if grant.step == Step::Fast1 { 19 } else { 22 } {
        return Err("negative count or unexpected simulation".into());
    }
    Ok(cases)
}
