use emo_contracts::{Contracts, Envelope, sha256};
use serde_json::{Value, json};
use std::sync::OnceLock;
use worker_rpc::{
    Result,
    plan::{Registration, Stage, propose},
};

pub const SOURCE: &[u8] = include_bytes!("../../fixtures/plan/source.json");
pub const RECEIVED: &[u8] = include_bytes!("../../fixtures/plan/received.json");
pub const ADVANCED: &[u8] = include_bytes!("../../fixtures/plan/advanced.json");

pub fn contracts() -> &'static Contracts {
    static REGISTRY: OnceLock<Contracts> = OnceLock::new();
    REGISTRY.get_or_init(|| Contracts::new().unwrap())
}

pub fn parse(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

pub fn encode(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

pub fn change(bytes: &[u8], path: &str, value: Value) -> Vec<u8> {
    let mut document = parse(bytes);
    *document
        .pointer_mut(path)
        .unwrap_or_else(|| panic!("unknown path {path}")) = value;
    encode(&document)
}

pub fn seal(original: &Envelope, bytes: Vec<u8>) -> Envelope {
    Envelope {
        payload_sha256: sha256(&bytes),
        payload_utf8_json: bytes,
        ..original.clone()
    }
}

pub fn issue(source: &[u8]) -> Registration<'static> {
    Registration::issue(contracts(), source).unwrap()
}

#[derive(Clone)]
pub struct Delivery {
    pub response: Envelope,
    pub output: Vec<u8>,
}

impl Delivery {
    pub fn new(job: &Registration<'_>) -> Self {
        let (response, output) = propose(contracts(), job.task(), job.input()).unwrap();
        Self { response, output }
    }

    pub fn result(&self, path: &str, value: Value) -> Self {
        let bytes = change(&self.response.payload_utf8_json, path, value);
        Self {
            response: seal(&self.response, bytes),
            output: self.output.clone(),
        }
    }

    // Reseal the actual changed bytes to get past the transport digest check.
    pub fn replace(&self, output: Vec<u8>) -> Self {
        let mut result = parse(&self.response.payload_utf8_json);
        result["outputs"][0]["digest"] = json!(sha256(&output));
        result["outputs"][0]["byte_length"] = json!(output.len());
        Self {
            response: seal(&self.response, encode(&result)),
            output,
        }
    }

    pub fn plan(&self, path: &str, value: Value) -> Self {
        self.replace(change(&self.output, path, value))
    }

    pub fn review(
        &self,
        job: &mut Registration<'_>,
        received: &[u8],
        before: &[u8],
    ) -> Result<Value> {
        job.review(&self.response, &self.output, |stage| {
            Ok(match stage {
                Stage::Received => received.to_vec(),
                Stage::BeforeUse => before.to_vec(),
            })
        })
    }

    pub fn evaluate(&self) -> Result<Value> {
        self.review(&mut issue(SOURCE), RECEIVED, ADVANCED)
    }

    pub fn invalid(&self, label: &str) {
        let error = self.evaluate().expect_err(label);
        assert!(!error.to_string().is_empty());
    }
}

pub fn evaluate(received: &[u8], before: &[u8]) -> Value {
    let mut job = issue(SOURCE);
    Delivery::new(&job)
        .review(&mut job, received, before)
        .unwrap()
}

pub fn rejects(report: &Value, stage: &str, reason: &str) {
    assert_eq!(report["disposition"], "rejected", "{stage} {reason}");
    assert_eq!(report["stage"], stage);
    assert_eq!(report["reason"], reason);
    assert_eq!(report[stage]["passed"], false);
    if stage == "received" {
        assert!(report["before_use"].is_null());
    } else {
        assert_eq!(report["received"]["passed"], true);
    }
}

pub fn both_stages(path: &str, value: Value, reason: &str) {
    for (stage, base) in [("received", RECEIVED), ("before_use", ADVANCED)] {
        let mut live = parse(&change(base, path, value.clone()));
        live["workspace"]["source_state"] = live["state"].clone();
        live["workspace"]["logical_sim_time_ms"] = live["clock"]["sim_time_ms"].clone();
        let bytes = encode(&live);
        let report = if stage == "received" {
            evaluate(&bytes, ADVANCED)
        } else {
            evaluate(RECEIVED, &bytes)
        };
        rejects(&report, stage, reason);
        assert_eq!(report[stage]["snapshot"]["workspace"], live["workspace"]);
        assert_eq!(report[stage]["snapshot_sha256"], sha256(&bytes));
        eprintln!(
            "{path} -> {stage} {reason} {}",
            live["workspace"]["workspace_id"]
        );
    }
}
