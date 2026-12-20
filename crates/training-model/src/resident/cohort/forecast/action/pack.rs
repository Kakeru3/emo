//! The one-window parent is frozen. Its receipt binds all weights and the
//! evidence of the update. It never contains a resumable optimizer.
use super::storage::{archived, digest};
use crate::{
    Model, Profile, checkpoint,
    resident::cohort::{
        GENERATION, Result, SOFTWARE, WEIGHT_SEED, contract::Purpose, decode, err,
        evidence::Archive, hash, learn::Frozen, sha,
    },
};
use burn::{module::Module, nn::LinearConfig, store::ModuleRecord, tensor::Device};
use burn_pack::{Bytes, DType, Reader, Writer};
use cycle_encoder::model::Encoder;
use emo_training_data::Row;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

type Table = BTreeMap<String, (Vec<usize>, String)>;
type Ids = BTreeMap<String, u64>;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Weights {
    model: String,
    projection: String,
    fast: String,
    table: Table,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    model: String,
    projection: String,
    length: usize,
    sha256: String,
    ids: Ids,
    weights: Weights,
    loss_bits: u32,
    denominators: [u64; 6],
    support: Support,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Support {
    fit_tail: String,
    initial: String,
    optimizer: String,
    changed: Vec<String>,
    both_nonzero: Vec<String>,
}

fn active(name: &str) -> bool {
    matches!(
        name.split('.').next(),
        Some("encoder" | "short" | "long" | "receipt" | "transition")
    ) || name.starts_with("cross.0.")
        || name.starts_with("cells.0.")
}

// Derive sizes from the architecture. Never allocate based on a shape in a file.
fn layout() -> BTreeMap<String, Vec<usize>> {
    let mut paths = BTreeMap::new();
    let mut linear = |name: &str, input, output| {
        paths.insert(format!("{name}.weight"), vec![input, output]);
        paths.insert(format!("{name}.bias"), vec![output]);
    };
    linear("encoder", 32, 128);
    let dims = Profile::Full.dims();
    let width = Profile::Full.width();
    let hidden = dims.iter().sum::<usize>();
    for (group, n) in dims.into_iter().enumerate() {
        if group > 0 {
            linear(&format!("pools.{}", group - 1), width * 7, width);
        }
        linear(&format!("cross.{group}"), hidden - n, width);
        for gate in ["update", "reset", "new"] {
            let prefix = format!("cells.{group}.{gate}_gate");
            linear(&format!("{prefix}.hidden_transform"), n, n);
            linear(&format!("{prefix}.input_transform"), width, n);
        }
    }
    linear("transition", hidden + 6, hidden);
    linear("short", hidden, 18);
    linear("long", hidden, 12);
    linear("receipt", hidden, 1);
    paths
}

fn fast(table: &Table) -> Result<String> {
    hash(
        &table
            .iter()
            .filter(|(p, _)| p.starts_with("cells.0."))
            .collect::<Vec<_>>(),
    )
}

fn validate_weights(w: &Weights) -> Result<()> {
    let shapes = layout();
    if w.table.len() != 56
        || w.table.len() != shapes.len()
        || !digest(&w.model)
        || !digest(&w.projection)
        || w.table
            .iter()
            .any(|(path, (shape, value))| shapes.get(path) != Some(shape) || !digest(value))
        || fast(&w.table)? != w.fast
    {
        return Err("parent path, shape or value digest".into());
    }
    Ok(())
}

fn reader(bytes: Bytes) -> Result<Reader> {
    let prefix = bytes
        .get(..burn_pack::HEADER_SIZE)
        .ok_or("short parent header")?;
    let header = burn_pack::Header::from_bytes(prefix).map_err(err)?;
    if !cfg!(target_endian = "little")
        || bytes.len() > 96 << 20
        || header.version != 1
        || header.metadata_size > 65536
    {
        return Err("parent version, metadata or length".into());
    }
    let source = Reader::from_bytes(bytes).map_err(err)?;
    if !source.metadata().is_empty()
        || !source.scalars().is_empty()
        || source.tensor_names().len() != 56
    {
        return Err("parent metadata or path count".into());
    }
    Ok(source)
}

fn export(m: &Model) -> Result<Bytes> {
    let r = reader(m.clone().into_record().into_bytes().map_err(err)?)?;
    Writer::new(r.into_tensors().map_err(err)?)
        .into_bytes()
        .map_err(err)
}

fn parameters(tensors: Vec<burn_pack::Tensor>, expected: &Table) -> Result<Ids> {
    let mut ids = Ids::new();
    let mut used = BTreeSet::new();
    for t in tensors {
        let (shape, digest) = expected.get(&t.name).ok_or("foreign parent path")?;
        let id = t.param_id.ok_or("missing parent id")?;
        if !used.insert(id) || ids.insert(t.name.clone(), id).is_some() {
            return Err("duplicate parent id or path".into());
        }
        let length = 4 * shape.iter().product::<usize>();
        if t.dtype != DType::F32 || &t.shape.to_vec() != shape || t.byte_len() != length {
            return Err("parent type, rank or length".into());
        }
        let raw = t.into_bytes().map_err(err)?;
        if raw.len() != length
            || raw
                .as_chunks::<4>()
                .0
                .iter()
                .any(|x| !f32::from_le_bytes(*x).is_finite())
        {
            return Err("invalid parent values".into());
        }
        if sha(&raw) != *digest {
            return Err("parent value digest".into());
        }
    }
    if ids.len() != expected.len() {
        return Err("missing parent path".into());
    }
    Ok(ids)
}

fn validate_support(paths: &[String], required: &str) -> Result<()> {
    let shapes = layout();
    if paths.windows(2).any(|p| p[0] >= p[1])
        || paths.iter().any(|p| !active(p) || !shapes.contains_key(p))
        || !paths.iter().any(|p| p == "encoder.weight")
        || !paths
            .iter()
            .any(|p| p.starts_with("cells.0.") && p.ends_with(".weight"))
    {
        return Err(format!("missing parent {required}"));
    }
    Ok(())
}

fn support(open: &Value, step: &Value, after: &Weights, tail: String) -> Result<Support> {
    let before: Weights = serde_json::from_value(open["initial"].clone()).map_err(err)?;
    validate_weights(&before)?;
    validate_weights(after)?;
    let optimizer = &step["optimizer"];
    let moments = optimizer["moments"].as_object().ok_or("parent moments")?;
    if optimizer["steps"] != 1 || moments.len() != 48 {
        return Err("parent optimizer count or clock".into());
    }
    let mut changed = Vec::new();
    let mut both_nonzero = Vec::new();
    for (name, tensor) in &before.table {
        if tensor != &after.table[name] {
            if !active(name) {
                return Err("inactive parent parameter changed".into());
            }
            changed.push(name.clone());
        }
        if active(name) {
            let mut both = true;
            for index in [1, 2] {
                let key = format!("{name}/{index}");
                let pair = moments
                    .get(&key)
                    .and_then(Value::as_array)
                    .ok_or("parent moment key")?;
                if pair.len() != 2 || !pair[0].as_str().is_some_and(digest) {
                    return Err("parent moment format".into());
                }
                both &= pair[1].as_bool().ok_or("parent moment support")?;
            }
            if both {
                both_nonzero.push(name.clone());
            }
        }
    }
    if before.model == after.model
        || before.projection == after.projection
        || before.fast == after.fast
    {
        return Err("unchanged parent".into());
    }
    validate_support(&changed, "changes")?;
    validate_support(&both_nonzero, "moment pairs")?;
    Ok(Support {
        fit_tail: tail,
        initial: hash(&before)?,
        optimizer: hash(optimizer)?,
        changed,
        both_nonzero,
    })
}

// The archive still owns its in-memory expectations. Read each pair between
// two full checks and require the receipt chain to end at that exact tail.
fn read_json(file: &Path) -> Result<(Value, usize, String)> {
    let raw = archived(file)?;
    Ok((decode(&raw)?, raw.len(), sha(&raw)))
}

type Labels = Vec<[Option<u32>; 30]>;
fn fit_records(archive: &Archive, rows: &[Row]) -> Result<(Value, Value, Value, Labels)> {
    archive.check()?;
    let files = archive.root().join("records");
    let mut names = fs::read_dir(&files)
        .map_err(err)?
        .map(|e| {
            e.map_err(err)?
                .file_name()
                .into_string()
                .map_err(|_| "parent filename".to_string())
        })
        .collect::<Result<Vec<_>>>()?;
    names.sort();
    let first = names
        .len()
        .checked_sub(203)
        .ok_or("missing parent records")?;
    if rows.len() != 200 {
        return Err("parent training row count".into());
    }
    let mut run = None;
    let mut previous = None;
    let mut records = Vec::new();
    let mut labels = Vec::with_capacity(200);
    for (i, name) in names.iter().enumerate() {
        let (body, length, key) = read_json(&files.join(name))?;
        let (receipt, _, next) = read_json(&archive.root().join("receipts").join(name))?;
        let id = body["run"].as_str().ok_or("parent run")?;
        let payload = &body["record"];
        if run.get_or_insert_with(|| id.to_string()) != id
            || id.is_empty()
            || body["id"].as_str() != Some(name.as_str())
            || body["generation"] != GENERATION
            || body["version"] != 1
            || body["purpose"] != SOFTWARE
            || receipt
                != json!({"id":name, "generation":GENERATION,"version":1,
                "purpose":"external_receipt","run":id,"order":i,"length":length,
                "sha256":key,"content":hash(payload)?,"previous_receipt":previous})
        {
            return Err("parent receipt chain".into());
        }
        previous = Some(next);
        if i < first {
            if name.contains("-fit-") || name.ends_with("-frozen.json") {
                return Err("second parent fit".into());
            }
            continue;
        }
        let label = match i - first {
            0 => "fit-open",
            n @ 1..=200 => {
                let row = &rows[n - 1];
                if row.tick != n as u64
                    || payload["parent"] != "long-0"
                    || payload["row"] != json!(row)
                    || payload["labels"].as_array().map(Vec::len) != Some(30)
                {
                    return Err("different training input".into());
                }
                labels.push(serde_json::from_value(payload["labels"].clone()).map_err(err)?);
                "fit-input"
            }
            201 => "fit-step",
            _ => "frozen",
        };
        if *name != format!("{i:06}-{label}.json") {
            return Err("parent archive order".into());
        }
        if label != "fit-input" {
            records.push(body["record"].clone());
        }
    }
    archive.check()?;
    if previous.as_deref() != archive.tail() {
        return Err("parent archive tail".into());
    }
    let [open, step, frozen]: [Value; 3] = records.try_into().map_err(|_| "parent records")?;
    if open["ticket"]["purpose"] != json!(Purpose::Fit)
        || open["ticket"]["id"]["id"] != "long-0"
        || open["ticket"]["limit"] != 200
        || open["empty"]["tick"] != 0
        || step["parent"] != "long-0"
        || step["due"] != json!([200, 20, 0])
        || step["forward"]["tick"] != 200
        || step["forward"]["due"] != step["due"]
        || step["forward"]["remaining"] != json!([0, 200])
        || step["independent"]["loss_counts"] != step["denominators"]
    {
        return Err("parent clock or support".into());
    }
    Ok((open, step, frozen, labels))
}

fn receipt(value: &Value) -> Result<Receipt> {
    let summary: Receipt = serde_json::from_value(value.clone()).map_err(err)?;
    let w = &summary.weights;
    let audit = &summary.support;
    let loss = f32::from_bits(summary.loss_bits);
    validate_weights(w)?;
    validate_support(&audit.changed, "changes")?;
    validate_support(&audit.both_nonzero, "moment pairs")?;
    if summary.model != w.model
        || summary.projection != w.projection
        || summary.length > 96 << 20
        || summary.length < burn_pack::HEADER_SIZE
        || ![
            &summary.sha256,
            &audit.fit_tail,
            &audit.initial,
            &audit.optimizer,
        ]
        .into_iter()
        .all(|s| digest(s))
        || summary.ids.keys().ne(w.table.keys())
        || summary.ids.values().collect::<BTreeSet<_>>().len() != 56
        || !loss.is_finite()
        || loss < 0.
        || summary.denominators.contains(&0)
    {
        return Err("parent receipt values".into());
    }
    Ok(summary)
}

fn identity(model: &Model, w: &Weights) -> Result<()> {
    if model.encoder.weight.val().is_autodiff()
        || format!("sha256:{}", checkpoint::weight_hash(model)) != w.model
        || format!("sha256:{}", Encoder::linear_digest(&model.encoder)) != w.projection
    {
        return Err("unfrozen or foreign parent".into());
    }
    Ok(())
}

fn authenticate(raw: &[u8], expected: &Receipt) -> Result<()> {
    if raw.len() != expected.length || sha(raw) != expected.sha256 {
        return Err("parent length or digest".into());
    }
    Ok(())
}

fn verify_ids(raw: Bytes, expected: &Receipt) -> Result<()> {
    let tensors = reader(raw)?.into_tensors().map_err(err)?;
    if parameters(tensors, &expected.weights.table)? != expected.ids {
        return Err("foreign parent ids".into());
    }
    Ok(())
}

pub(super) fn seal(
    frozen: &Frozen,
    archive: &Archive,
    rows: &[Row],
) -> Result<(Vec<u8>, Value, Labels)> {
    let (open, step, end, labels) = fit_records(archive, rows)?;
    let weights: Weights = serde_json::from_value(step["weights"].clone()).map_err(err)?;
    let support = support(
        &open,
        &step,
        &weights,
        archive.tail().ok_or("no fit tail")?.to_string(),
    )?;
    if end != json!({"additional_steps":0,"weights":weights.model})
        || frozen.digest() != weights.model
    {
        return Err("different parent publication".into());
    }
    identity(frozen.model(), &weights)?;
    let raw = export(frozen.model())?.shared();
    let ids = parameters(
        reader(raw.clone())?.into_tensors().map_err(err)?,
        &weights.table,
    )?;
    let summary = json!(Receipt {
        model: weights.model.clone(),
        projection: weights.projection.clone(),
        length: raw.len(),
        sha256: sha(&raw),
        ids,
        weights,
        loss_bits: serde_json::from_value(step["loss_bits"].clone()).map_err(err)?,
        denominators: serde_json::from_value(step["denominators"].clone()).map_err(err)?,
        support,
    });
    receipt(&summary)?;
    Ok((raw.to_vec(), summary, labels))
}

pub(super) fn check(model: &Model, summary: &Value) -> Result<()> {
    let expected = receipt(summary)?;
    identity(model, &expected.weights)?;
    let raw = export(model)?;
    authenticate(&raw, &expected)?;
    verify_ids(raw, &expected)
}

pub(super) fn restore(raw: &[u8], summary: &Value) -> Result<Model> {
    let expected = receipt(summary)?;
    authenticate(raw, &expected)?;
    let trusted = Bytes::from_bytes_vec(raw.to_vec()).shared();
    verify_ids(trusted.clone(), &expected)?;
    let record = ModuleRecord::from_bytes(trusted).map_err(err)?;
    let d = &Device::flex();
    d.seed(WEIGHT_SEED);
    let template = Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(d), d);
    let model = template.try_load_record(record).map_err(err)?;
    identity(&model, &expected.weights)?;
    if &export(&model)?[..] != raw {
        return Err("parent re-export".into());
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use burn_pack::Tensor;

    fn tensor(name: &str, id: u64, value: f32) -> Tensor {
        Tensor::new(
            name.into(),
            DType::F32,
            vec![1],
            Some(id),
            Bytes::from_bytes_vec(value.to_le_bytes().to_vec()),
        )
    }

    #[test]
    fn pack_requires_an_exact_bijection_and_finite_values_before_loading() {
        let table = Table::from([
            ("a".into(), (vec![1], sha(&1_f32.to_le_bytes()))),
            ("b".into(), (vec![1], sha(&2_f32.to_le_bytes()))),
        ]);
        let a = || tensor("a", 1, 1.);
        let b = || tensor("b", 2, 2.);
        assert_eq!(
            parameters(vec![b(), a()], &table).unwrap(),
            Ids::from([("a".into(), 1), ("b".into(), 2)])
        );
        let rank = Tensor::new(
            "b".into(),
            DType::F32,
            vec![1, 1],
            Some(2),
            Bytes::from_bytes_vec(2_f32.to_le_bytes().to_vec()),
        );
        let mut kind = b();
        kind.dtype = DType::I32;
        for (parameters_in, reason) in [
            (vec![a()], "missing parent path"),
            (vec![a(), tensor("b", 1, 2.)], "duplicate parent id or path"),
            (vec![a(), tensor("a", 2, 2.)], "duplicate parent id or path"),
            (vec![a(), tensor("c", 2, 2.)], "foreign parent path"),
            (vec![a(), rank], "parent type, rank or length"),
            (vec![a(), kind], "parent type, rank or length"),
            (vec![a(), tensor("b", 2, f32::NAN)], "invalid parent values"),
            (
                vec![a(), tensor("b", 2, f32::from_bits(2_f32.to_bits() ^ 1))],
                "parent value digest",
            ),
        ] {
            assert_eq!(parameters(parameters_in, &table).unwrap_err(), reason);
        }
    }

    fn fixture() -> (Value, Value, Weights) {
        let initial = sha(b"initial");
        let changed = sha(b"changed");
        let table = layout()
            .into_iter()
            .map(|(name, dims)| (name, (dims, initial.clone())))
            .collect::<Table>();
        let mut w = Weights {
            model: initial.clone(),
            projection: initial.clone(),
            fast: fast(&table).unwrap(),
            table,
        };
        let open = json!({"initial": w});
        let mut moments = json!({});
        for (path, (_, digest)) in &mut w.table {
            if active(path) {
                *digest = changed.clone();
                for order in [1, 2] {
                    moments[format!("{path}/{order}")] = json!([changed, true]);
                }
            }
        }
        w.model = changed.clone();
        w.projection = changed;
        w.fast = fast(&w.table).unwrap();
        (open, json!({"optimizer":{"steps":1,"moments":moments}}), w)
    }

    #[test]
    fn one_window_cannot_change_dormant_weights_or_lose_optimizer_evidence() {
        let (open, step, mut w) = fixture();
        let run = |s: &Value, w: &Weights| support(&open, s, w, sha(b"fit"));
        let p = run(&step, &w).unwrap();
        assert_eq!(p.changed.len(), 24);
        assert_eq!(p.both_nonzero.len(), 24);
        assert_eq!(w.table.len(), 56);
        for (key, value, reason) in [
            ("steps", json!(2), "parent optimizer count or clock"),
            ("moments", json!({}), "parent optimizer count or clock"),
        ] {
            let mut other = step.clone();
            other["optimizer"][key] = value;
            assert_eq!(run(&other, &w).unwrap_err(), reason);
        }
        let mut absent = step.clone();
        absent["optimizer"]["moments"]["encoder.weight/2"][1] = json!(false);
        assert_eq!(run(&absent, &w).unwrap_err(), "missing parent moment pairs");
        let mut missing = step.clone();
        let moments = missing["optimizer"]["moments"].as_object_mut().unwrap();
        let swapped = moments.remove("encoder.weight/1").unwrap();
        moments.insert("pools.1.weight/1".into(), swapped);
        assert_eq!(run(&missing, &w).unwrap_err(), "parent moment key");
        w.table.get_mut("pools.1.weight").unwrap().1 = sha(b"foreign");
        assert_eq!(
            run(&step, &w).unwrap_err(),
            "inactive parent parameter changed"
        );
    }

    #[test]
    fn altered_summary_shape_id_or_hash_does_not_authorize_loading() {
        let (open, step, w) = fixture();
        let bytes = [0; 32];
        let expected = json!(Receipt {
            model: w.model.clone(),
            projection: w.projection.clone(),
            length: bytes.len(),
            sha256: sha(&bytes),
            ids: w
                .table
                .keys()
                .enumerate()
                .map(|(i, k)| (k.clone(), i as u64))
                .collect(),
            support: support(&open, &step, &w, sha(b"fit")).unwrap(),
            weights: w,
            loss_bits: 0,
            denominators: [1; 6],
        });
        let good = receipt(&expected).unwrap();
        authenticate(&bytes, &good).unwrap();
        for bad in [bytes[..31].to_vec(), vec![0; 33], vec![1; 32]] {
            assert_eq!(
                authenticate(&bad, &good).unwrap_err(),
                "parent length or digest"
            );
        }
        let mut value = expected.clone();
        value["weights"]["table"]["encoder.weight"][0] = json!([128, 32]);
        assert_eq!(
            receipt(&value).unwrap_err(),
            "parent path, shape or value digest"
        );
        let mut value = expected.clone();
        value["ids"]["encoder.weight"] = expected["ids"]["encoder.bias"].clone();
        assert_eq!(receipt(&value).unwrap_err(), "parent receipt values");
        let mut value = expected.clone();
        value["projection"] = json!(sha(b"different"));
        assert_eq!(receipt(&value).unwrap_err(), "parent receipt values");
        let mut value = expected;
        value["loss_bits"] = json!(f32::INFINITY.to_bits());
        assert_eq!(receipt(&value).unwrap_err(), "parent receipt values");
    }

    #[test]
    fn well_formed_small_pack_is_not_a_parent_and_metadata_has_a_limit() {
        let short = Bytes::from_bytes_vec(vec![0; burn_pack::HEADER_SIZE - 1]);
        assert_eq!(reader(short).err().unwrap(), "short parent header");
        let raw = Writer::new(vec![tensor("a", 1, 1.)]).into_bytes().unwrap();
        assert_eq!(reader(raw).err().unwrap(), "parent metadata or path count");

        for version in [1, 2] {
            let mut header = burn_pack::Header::new(65537);
            header.version = version;
            if version == 2 {
                header.metadata_size = 1;
            }
            let raw = Bytes::from_bytes_vec(header.into_bytes().to_vec());
            assert_eq!(
                reader(raw).err().unwrap(),
                "parent version, metadata or length"
            );
        }
    }
}

#[cfg(test)]
mod archive_tests {
    use super::*;
    use emo_training_data::{Action, Forecast, HORIZONS, Observation, Scene};

    // Only the serialization boundary is under test. There is no world, fit
    // ticket or predictor behind these rows.
    fn empty(tick: u64) -> Row {
        Row {
            tick,
            sim_ms: tick * 100,
            mid_update: tick.is_multiple_of(10),
            slow_update: false,
            input: Observation {
                scene: Scene::Work,
                action: Action::Work,
                nutrition: Some(0),
                fatigue: None,
                project_progress: None,
                known_promise: None,
                observed_promise_event: None,
                notice: None,
                last_notice: None,
                project_epoch: None,
                partner_response: None,
                task_succeeded: None,
                receipt: None,
                observed_shared_completions: 0,
                observed_replies: 0,
            },
            future: HORIZONS.map(|offset_ticks| Forecast {
                offset_ticks,
                observed: None,
            }),
        }
    }

    #[test]
    fn external_receipt_chain_preserves_row_order_and_missing_labels() {
        let tmp = tempfile::tempdir().unwrap();
        let mut archive = Archive::new(tmp.path()).unwrap();
        archive.record("link", json!({"fixture":true})).unwrap();
        archive
            .record(
                "fit-open",
                json!({
                    "ticket":{"id":{"id":"long-0"},"limit":200,"purpose":"fit"},
                    "empty":{"tick":0}
                }),
            )
            .unwrap();
        let mut rows = (1..=200).map(empty).collect::<Vec<_>>();
        let mut mask = [None::<u32>; 30];
        mask[0] = Some(0);
        for row in &rows {
            archive
                .record(
                    "fit-input",
                    json!({"parent":"long-0","row":row,"labels":mask}),
                )
                .unwrap();
        }
        let counts = [1, 2, 3, 4, 5, 6];
        archive.record("fit-step",json!({
            "parent":"long-0","due":[200,20,0],"forward":{"tick":200,"due":[200,20,0],"remaining":[0,200]},
            "denominators":counts,"independent":{"loss_counts":counts}
        })).unwrap();
        archive
            .record("frozen", json!({"additional_steps":0}))
            .unwrap();
        let (_, _, _, labels) = fit_records(&archive, &rows).unwrap();
        assert_eq!(labels, vec![mask; 200]);
        rows[199].input.nutrition = None;
        assert_eq!(
            fit_records(&archive, &rows).unwrap_err(),
            "different training input"
        );
        rows[199].input.nutrition = Some(0);
        archive
            .record("frozen", json!({"additional_steps":0}))
            .unwrap();
        assert_eq!(
            fit_records(&archive, &rows).unwrap_err(),
            "second parent fit"
        );
    }
}
