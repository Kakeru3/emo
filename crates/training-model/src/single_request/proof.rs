//! Independent comparison of the two Burnpack moment tensors and step counters per parameter.
//! Burnpack v1 stores CBOR metadata and 256-byte-aligned raw tensor data. The optimizer
//! record API does not expose named values. This reader accepts only the metadata types
//! emitted by the registered AdamW, and hashes sorted parameter paths instead of file order.
use super::*;
use std::collections::BTreeMap;
use std::io::Read;

fn cbor(input: &mut &[u8], depth: usize) -> Result<Value> {
    if depth > 12 {
        return Err("deep Adam metadata".into());
    }
    let mut lead = [0];
    input.read_exact(&mut lead).map_err(err)?;
    let major = lead[0] >> 5;
    let low = lead[0] & 31;
    let n = match low {
        0..=23 => low as u64,
        24..=27 => {
            let bytes = 1usize << (low - 24);
            let mut b = [0; 8];
            input.read_exact(&mut b[8 - bytes..]).map_err(err)?;
            u64::from_be_bytes(b)
        }
        _ => return Err("indefinite Adam metadata".into()),
    };
    match major {
        0 => Ok(n.into()),
        1 => Ok((!i64::try_from(n).map_err(err)?).into()),
        3 => {
            let (str, rest) = input
                .split_at_checked(usize::try_from(n).map_err(err)?)
                .ok_or("short Adam name")?;
            *input = rest;
            Ok(std::str::from_utf8(str).map_err(err)?.into())
        }
        4 if n < 128 => Ok(Value::Array(
            (0..n)
                .map(|_| cbor(input, depth + 1))
                .collect::<Result<_>>()?,
        )),
        5 if n < 128 => {
            let mut m = serde_json::Map::new();
            for _ in 0..n {
                let key = cbor(input, depth + 1)?
                    .as_str()
                    .ok_or("invalid Adam key")?
                    .to_owned();
                if m.insert(key, cbor(input, depth + 1)?).is_some() {
                    return Err("duplicate Adam key".into());
                }
            }
            Ok(Value::Object(m))
        }
        7 if low == 26 => Ok(json!(f32::from_bits(n as u32))),
        7 if low == 27 => Ok(json!(f64::from_bits(n))),
        _ => Err("unknown Adam metadata type".into()),
    }
}
pub(super) fn metadata(b: &[u8]) -> Result<(Value, usize)> {
    let h = b.get(..10).ok_or("missing Burnpack header")?;
    if h[..6] != *b"NRUB\x01\x00" {
        return Err("unsupported Adam format".into());
    }
    let size = u32::from_le_bytes(h[6..10].try_into().unwrap()) as usize;
    if size > 65536 {
        return Err("oversize Adam metadata".into());
    }
    let mut meta = b.get(10..10 + size).ok_or("short Adam metadata")?;
    let m = cbor(&mut meta, 0)?;
    if !meta.is_empty() {
        return Err("trailing Adam metadata".into());
    }
    Ok((m, (10 + size).next_multiple_of(256)))
}

fn moment_hash(path: &Path, expected: &str) -> Result<String> {
    let b = fs::read(path).map_err(err)?;
    if cycle_encoder::sha(&b) != expected {
        return Err("cold comparison optimizer payload changed".into());
    }
    let (m, offset) = metadata(&b)?;
    let data = b.get(offset..).ok_or("missing Adam tensor payload")?;
    let paths = m["metadata"].as_object().ok_or("missing parameter paths")?;
    let name = |k: &str| -> Result<String> {
        let (id, field) = k.split_once('.').ok_or("invalid Adam parameter")?;
        Ok(format!(
            "{}.{}",
            paths
                .get(id)
                .and_then(Value::as_str)
                .ok_or("unbound Adam field")?,
            field
        ))
    };
    let mut values = BTreeMap::new();
    let tensors = m["tensors"].as_object().ok_or("missing Adam tensors")?;
    if tensors.len() != 4 || paths.len() != 2 {
        return Err("expected two AdamW moments each for weight and bias".into());
    }
    for (k, t) in tensors {
        let i = |n: usize| -> Result<usize> {
            t["data_offsets"][n]
                .as_u64()
                .ok_or("bad tensor offset")?
                .try_into()
                .map_err(err)
        };
        let bytes = data.get(i(0)?..i(1)?).ok_or("bad Adam tensor region")?;
        values.insert(
            name(k)?,
            json!([t["dtype"], t["shape"], cycle_encoder::sha(bytes)]),
        );
    }
    for (k, v) in m["scalars"].as_object().ok_or("missing Adam steps")? {
        values.insert(name(k)?, v.clone());
    }
    Ok(cycle_encoder::digest(&values))
}
pub fn cold_comparison(
    archive: &Path,
    warm: &Path,
    cold: &Path,
    warm_tip: &str,
    cold_tip: &str,
) -> Result<Value> {
    let (reg, exe) = committed_registration(archive, warm, Caller::Trainer)?;
    if committed_registration(archive, cold, Caller::Trainer)? != (reg.clone(), exe.clone()) {
        return Err("incompatible training registrations".into());
    }
    let p = parent(archive)?;
    let mut moments = Vec::new();
    let mut sides = Vec::new();
    for (r, tip) in [(warm, warm_tip), (cold, cold_tip)] {
        let (chain, _) = read_chain(r, &reg, &exe, tip, &p)?;
        let c = chain.get(1).ok_or("incomplete continuation")?;
        let dir = r.join(segment(2));
        moments.push([
            moment_hash(&dir.join(PAYLOADS[1]), &c.payloads[1])?,
            moment_hash(&dir.join(PAYLOADS[3]), &c.payloads[3])?,
        ]);
        sides.push(json!({"weights":c.weights,"transition_adamw_sha256":c.transition_adamw_sha256,"updates":cycle_encoder::digest(&c.updates),"controls":c.controls}));
    }
    if sides[0] != sides[1] || moments[0] != moments[1] {
        return Err("cold continuation differs from continuous training".into());
    }
    Ok(
        json!({"through_update":2,"same_state":sides[0],"optimizer_semantic_sha256":moments[0],"diagnostic_updates_per_arm":1}),
    )
}

/// The ordinary and branch teacher streams are independent from the tensors accepted by AdamW.
/// Bind request correspondence, per-label availability/value and exact signed receipt evidence.
#[derive(Default)]
struct Support {
    groups: [u64; 6],
    valid: [u64; 30],
    positive: [u64; 30],
    receipts: [u64; 3],
    ordinary_latent: u64,
    branch_latent: u64,
    branch_body: [u64; 2],
    controls: Controls,
}
fn witnessed(
    hash: &mut sha2::Sha256,
    tick: u64,
    request: Action,
    teacher: Action,
    labels: &[Option<f32>; 30],
    receipt: Option<bool>,
    latent: bool,
) -> Result<()> {
    use sha2::Digest;
    hash.update(
        serde_json::to_vec(&(
            tick,
            request,
            teacher,
            labels.map(|v| v.map(f32::to_bits)),
            receipt,
            latent,
        ))
        .map_err(err)?,
    );
    Ok(())
}
fn visible(o: &Observation) -> bool {
    o.nutrition.is_some() || o.fatigue.is_some() || o.project_progress.is_some()
}
fn ordinary(row: &Row, s: &mut Support) -> [Option<f32>; 30] {
    let mut y = [None; 30];
    for (j, entry) in row.future.iter().enumerate() {
        if let Some(o) = &entry.observed {
            let batch = &mut y[j * 6..j * 6 + 6];
            for (k, v) in [o.nutrition, o.fatigue, o.goal_progress]
                .into_iter()
                .enumerate()
            {
                batch[k] = v.map(|v| f32::from(v) / 1000.);
            }
            let binary = [
                o.task_succeeded,
                o.promise.and_then(|p| match p {
                    Promise::Kept => Some(true),
                    Promise::Missed => Some(false),
                    Promise::Awaiting => None,
                }),
                o.partner_observed_response,
            ];
            for (k, v) in binary.into_iter().enumerate() {
                batch[3 + k] = v.map(f32::from);
            }
        }
    }
    for (i, v) in y.iter().enumerate() {
        if let Some(v) = v {
            s.groups[[0, 0, 2, 1, 1, 3][i % 6]] += 1;
            s.valid[i] += 1;
            s.positive[i] += u64::from(i % 6 >= 3 && *v == 1.);
        }
    }
    s.receipts[match row.input.receipt {
        Some(true) => 0,
        Some(false) => 1,
        None => 2,
    }] += 1;
    s.groups[4] += u64::from(row.input.receipt.is_some());
    y
}
fn inspect_window(family: u32, item: &Value, oracle: &[Vec<String>]) -> Result<Support> {
    use emo_training_data::{Kind, ObservedWorld, Spec, Stream};
    use sha2::{Digest, Sha256};
    let spec = Spec::standard(Kind::Long, family, 713);
    let mut s = Support::default();
    let rows: Vec<_> = Stream::new(spec)?.take(200).collect();
    let mut factual = Sha256::new();
    let mut ordinary_rows = Sha256::new();
    for (j, row) in rows.iter().enumerate() {
        let y = ordinary(row, &mut s);
        let active = rows.get(j + 10).is_some_and(|r| visible(&r.input));
        s.ordinary_latent += u64::from(active);
        witnessed(
            &mut factual,
            row.tick,
            row.input.action,
            row.input.action,
            &y,
            row.input.receipt,
            active,
        )?;
        ordinary_rows.update(serde_json::to_vec(row).map_err(err)?);
    }
    let ordinary_hash = format!("{:x}", ordinary_rows.finalize());
    let mut traces = [factual.clone(), factual];
    let mut world = ObservedWorld::new(spec)?;
    let mut origin_index = 0;
    for t in 1..=799 {
        let now = world.advance(None).ok_or("early end")?;
        if !matches!(t % 100, 98 | 99) {
            continue;
        }
        let swap = (u64::from(family) + t / 100) % 2 == 1;
        let origin = &item["source"]["origins"][origin_index];
        if origin["swap_in_control"] != swap {
            return Err("wrong correspondence control schedule".into());
        }
        let mut labels = [[None; 30]; 2];
        let mut latent = [false; 2];
        let requests = [Action::Eat, Action::Rest];
        for (i, request) in requests.into_iter().enumerate() {
            let mut b = world.clone();
            let first = b.advance(Some(request)).ok_or("missing request")?;
            let mut trail = vec![];
            let mut endpoint = first.clone();
            for _ in 1..10 {
                endpoint = b.advance(None).ok_or("early response")?;
                trail.push(endpoint.action);
            }
            let measured = &origin["outcomes"][i];
            if measured["subsequent_actions"] != json!(trail)
                || measured["receipt"] != json!(first.receipt)
                || measured["end_progress_observed"] != endpoint.project_progress.is_some()
            {
                return Err("altered branch observation".into());
            }
            for (k, (x, y)) in [
                (now.nutrition, endpoint.nutrition),
                (now.fatigue, endpoint.fatigue),
            ]
            .into_iter()
            .enumerate()
            {
                labels[i][k] = y.map(|n| f32::from(n) / 1000.);
                s.branch_body[k] += u64::from(y.is_some());
                if let Some((x, y)) = x.zip(y) {
                    s.controls.sum_milli[i][k] += i64::from(y) - i64::from(x);
                    s.controls.count[i][k] += 1;
                }
            }
            latent[i] = visible(&endpoint);
            s.branch_latent += u64::from(latent[i]);
        }
        for (arm, trace) in traces.iter_mut().enumerate() {
            for (i, request) in requests.into_iter().enumerate() {
                let teacher = i ^ usize::from(arm == 1 && swap);
                witnessed(
                    trace,
                    t,
                    request,
                    requests[teacher],
                    &labels[teacher],
                    None,
                    latent[teacher],
                )?;
            }
        }
        origin_index += 1;
    }
    s.groups[0] += s.branch_body.iter().sum::<u64>();
    s.groups[5] = 2048 * (s.ordinary_latent + s.branch_latent);
    let source = &item["source"];
    check_oracle(source, oracle)?;
    let neg: Vec<_> = (0..30)
        .map(|i| {
            if i % 6 >= 3 {
                s.valid[i] - s.positive[i]
            } else {
                0
            }
        })
        .collect();
    if source["family"] != family
        || source["seed"] != 713
        || source["ordinary_rows"] != 200
        || source["prefix_ticks"] != 799
        || source["branch_ticks"] != 320
        || source["ordinary_rows_sha256"] != ordinary_hash
        || source["ordinary_valid_by_horizon_channel"] != json!(s.valid)
        || source["ordinary_positive_by_horizon_channel"] != json!(s.positive)
        || source["ordinary_negative_by_horizon_channel"] != json!(neg)
        || source["ordinary_receipt_accepted_rejected_missing"] != json!(s.receipts)
        || source["ordinary_latent_rows"] != s.ordinary_latent
        || source["branch_latent_rows"] != s.branch_latent
        || source["branch_body_observed"] != json!(s.branch_body)
    {
        return Err(format!(
            "changed observed support in training family {family}"
        ));
    }
    for (arm, trace) in ["correct", "control"].into_iter().zip(traces) {
        if item[arm]["counts"] != json!(s.groups)
            || item[arm]["fit_target_sha256"] != format!("{:x}", trace.finalize())
        {
            return Err(format!(
                "independent fit targets or denominators differ for {arm} in family {family}"
            ));
        }
    }
    Ok(s)
}
pub(super) fn observed_support(chain: &[Chunk]) -> Result<()> {
    let Some(c) = chain.last() else { return Ok(()) };
    let (oracle, _) = oracle()?;
    let mut controls = Controls::default();
    for (idx, (item, family)) in c.updates.iter().zip(families()).enumerate() {
        let s = inspect_window(family, item, &oracle[family as usize])?;
        controls.add(&s.controls);
        if let Some(saved) = chain.iter().find(|saved| saved.completed == idx + 1)
            && controls != saved.controls
        {
            return Err("observed training controls differ from checkpoint".into());
        }
    }
    Ok(())
}
pub fn verify_counts(archive: &Path, run: &Path, tip: &str) -> Result<Value> {
    let (reg, exe) = committed_registration(archive, run, Caller::Trainer)?;
    let (chain, _) = read_chain(run, &reg, &exe, tip, &parent(archive)?)?;
    let c = chain.last().ok_or("no training checkpoints")?;
    // read_chain has already regenerated support and the two full ordered target witnesses.
    let mut totals = [0u64; 6];
    for item in &c.updates {
        for (i, n) in totals.iter_mut().enumerate() {
            *n += item["correct"]["counts"][i]
                .as_u64()
                .ok_or("invalid count")?;
        }
    }
    Ok(json!({"verified_families":c.completed,"counts":totals,"weights":training::LOSS_WEIGHTS}))
}
