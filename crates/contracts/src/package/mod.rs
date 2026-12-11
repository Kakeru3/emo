//! Read-only checks of the released v2 design package.
mod files;
mod negative;
mod positive;
mod reference;

use jsonschema_value::cmp::equal;
use serde_json::{Value, json};
use std::{collections::BTreeMap, error::Error, io::Write, path::Path};

use crate::{Contracts, DOCUMENTS, semantics, strict_json, validate_schema};
use value_formation::AXES;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type Samples = BTreeMap<String, (String, Value)>;

struct Report<'a> {
    output: &'a mut dyn Write,
    rows: Vec<(&'static str, String)>,
}
impl Report<'_> {
    fn pass(&mut self, category: &'static str, name: &str) -> Result<()> {
        writeln!(self.output, "PASS\t{category}\t{name}")?;
        self.rows.push((category, name.to_string()));
        Ok(())
    }
    fn check(&mut self, category: &'static str, name: &str, passed: bool) -> Result<()> {
        if !passed {
            return Err(format!("{category}\t{name}").into());
        }
        self.pass(category, name)
    }
}

fn sample<'a>(samples: &'a Samples, kind: &str) -> Result<&'a Value> {
    samples
        .get(kind)
        .map(|(_, value)| value)
        .ok_or_else(|| format!("positive: missing {kind} fixture").into())
}
fn axis_values(value: Value) -> Value {
    Value::Object(
        AXES.iter()
            .map(|axis| (axis.to_string(), value.clone()))
            .collect(),
    )
}

// v2 references use URNs with JSON Pointers (including the same-document form).
fn resolve_refs(value: &Value, document: &str, schemas: &BTreeMap<&str, &Value>) -> Result<usize> {
    let mut count = 0;
    if let Some(object) = value.as_object() {
        if let Some(reference) = object.get("$ref") {
            let uri = reference.as_str().ok_or("schema: non-string $ref")?;
            let (id, pointer) = uri.split_once('#').unwrap_or((uri, ""));
            let id = if id.is_empty() { document } else { id };
            if schemas.get(id).and_then(|s| s.pointer(pointer)).is_none() {
                return Err(format!("schema: unresolved reference {uri} in {document}").into());
            }
            count += 1;
        }
        for child in object.values() {
            count += resolve_refs(child, document, schemas)?;
        }
    } else if let Some(array) = value.as_array() {
        for child in array {
            count += resolve_refs(child, document, schemas)?;
        }
    }
    Ok(count)
}

fn registry(root: &Path, report: &mut Report) -> Result<Contracts> {
    let mut documents = Vec::new();
    for doc in DOCUMENTS {
        let actual = files::read(root, doc.filename)?;
        let schema = doc.parse(&actual).map_err(|e| format!("schema: {e}"))?;
        report.pass("schema", &format!("{} はDraft 2020-12に適合", doc.filename))?;
        documents.push((doc, schema));
    }
    let schemas = documents
        .iter()
        .map(|(doc, schema)| (doc.id, schema))
        .collect::<BTreeMap<_, _>>();
    let mut refs = 0;
    for (id, schema) in &schemas {
        refs += resolve_refs(schema, id, &schemas)?;
    }
    let contracts = Contracts::compile(documents).map_err(|e| format!("schema: {e}"))?;
    report.pass("schema", &format!("ローカルregistry内の参照解決 {refs}件"))?;
    Ok(contracts)
}

fn cross_fixture(report: &mut Report, samples: &Samples, config: &Value) -> Result<()> {
    let task = sample(samples, "worker_task")?;
    let result = sample(samples, "worker_result")?;
    let frame = sample(samples, "perception_frame")?;
    report.check(
        "fixture",
        "例示task/resultの識別子と取消し世代",
        [
            "task_id",
            "attempt_id",
            "embodiment_epoch",
            "goal_epoch",
            "cancellation_generation",
            "read_set",
            "model_artifact_id",
        ]
        .iter()
        .all(|k| equal(&task[k], &result[k])),
    )?;
    report.check(
        "fixture",
        "例示task/resultの元状態と出力schema",
        equal(&task["state"], &result["based_on"])
            && task["expected_output_schema_id"] == result["outputs"][0]["schema_id"],
    )?;
    let integer = |v: &Value| {
        v.as_f64()
            .map(|n| n as u64)
            .ok_or("expected schema-validated integer")
    };
    let clock = &frame["clock"];
    let logical =
        integer(&clock["core_step"])?.checked_mul(integer(&config["scheduler"]["core_dt_ms"])?);
    report.check(
        "fixture",
        "例示frameの連番と論理時刻",
        equal(&frame["sensor_sequence"], &frame["source"]["source_seq"])
            && logical == Some(integer(&clock["sim_time_ms"])?),
    )
}

fn run(root: &Path, report: &mut Report) -> Result<()> {
    let contracts = registry(root, report)?;
    let config = strict_json::parse(&files::read(root, "06_reference_config.json")?)
        .map_err(|e| format!("config: {e}"))?;
    validate_schema(&contracts.config, &config).map_err(|e| format!("config: {e}"))?;
    report.pass("config", "初期設定の構造と値域")?;
    for (name, pass) in semantics::config_checks(&config) {
        report.check("config", name, pass)?;
    }
    let mut samples = Samples::new();
    let lines = files::text(root, "07_example_records.jsonl")?;
    for (index, line) in lines
        .lines()
        .filter(|line| !line.trim().is_empty())
        .enumerate()
    {
        let value = strict_json::parse(line.as_bytes())
            .map_err(|e| format!("positive: JSONL record {}: {e}", index + 1))?;
        let id = contracts
            .validate_example_value(&value)
            .map_err(|e| format!("positive: JSONL record {}: {e}", index + 1))?;
        let kind = value["kind"]
            .as_str()
            .ok_or("positive: missing record kind")?
            .to_owned();
        report.pass("positive", &format!("JSONL例{}: {kind}", index + 1))?;
        if samples.insert(kind.clone(), (id.into(), value)).is_some() {
            return Err(format!("positive: duplicate fixture {kind}").into());
        }
    }
    positive::extend(report, &contracts, &mut samples, &config)?;
    reference::check(report, &config, sample(&samples, "outcome_record")?)?;
    // Historical mutations address the first visible entity and the first inventory slot.
    for (kind, ptr) in [
        ("perception_frame", "/entities/0"),
        ("inventory_snapshot", "/inventory/slots/0"),
    ] {
        if sample(&samples, kind)?.pointer(ptr).is_none() {
            return Err(format!("negative: missing mutation input {kind}{ptr}").into());
        }
    }
    negative::check(report, &contracts, &samples)?;
    for (name, bytes) in [
        ("NaNを含むJSON", br#"{"x":NaN}"#.as_slice()),
        ("重複keyを含むJSON", br#"{"x":1,"x":2}"#),
    ] {
        report.check("negative", name, strict_json::parse(bytes).is_err())?;
    }
    for (name, pointer, bad) in [
        ("一様priorのずれ", "/values/prior_weights/0", json!(0.3)),
        ("Beta capの不一致", "/relationship/evidence_cap", json!(100)),
        (
            "latent更新周期の非整数倍",
            "/latent/update_interval_ms/1",
            json!(1050),
        ),
    ] {
        let mut changed = config.clone();
        *changed
            .pointer_mut(pointer)
            .ok_or("negative: missing reference config field")? = bad;
        report.check(
            "negative",
            &format!("{name}を設定整合で拒否"),
            semantics::config(&changed).is_err(),
        )?;
    }
    cross_fixture(report, &samples, &config)?;
    files::acceptance(root, report)?;
    files::idl(root, report)?;
    files::historical_report(root, report)?;
    files::manifest(root, report)?;
    Ok(())
}

/// Write a row for each completed check, then a scope summary. Any failure returns an error.
pub fn validate(directory: &Path, output: &mut dyn Write) -> Result<()> {
    let mut report = Report {
        output,
        rows: Vec::new(),
    };
    let result = directory
        .canonicalize()
        .map_err(|e| Box::<dyn Error>::from(format!("{}: {e}", directory.display())))
        .and_then(|root| run(&root, &mut report));
    if let Err(error) = result {
        writeln!(report.output, "FAIL\t{error}")?;
        return Err(error);
    }
    let mut counts = BTreeMap::new();
    for (category, _) in &report.rows {
        *counts.entry(category).or_insert(0) += 1;
    }
    let summary = json!({"status":"PASS","scope":"design_artifacts_and_synthetic_reference_arithmetic_only","schema_version":2,
        "checks":counts,"historical_checks":120,"top_level_types":23,"acceptance_tests":{"total":42,"status":"NOT_RUN"},
        "subjective_experience_verdict":"not_determined"});
    writeln!(report.output, "{summary}")?;
    Ok(())
}
