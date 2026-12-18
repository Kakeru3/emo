//! Offline v2 validation at the raw UTF-8 JSON and protobuf Envelope boundaries.
pub mod nutrition_pair;
pub mod package;
mod semantics;
mod strict_json;

use std::collections::BTreeMap;

use jsonschema::{Registry, Validator, draft202012};
use prost::Message;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[allow(dead_code)]
mod wire {
    include!(concat!(env!("OUT_DIR"), "/emotionai.v1.rs"));
}
pub use jsonschema_value::cmp::equal as json_schema_equal;
pub use wire::Envelope;

/// Return an exact, nonnegative v2 transport integer independent of how its
/// decimal point or exponent was written. The largest safe value is 2^53−1.
pub fn safe_integer(value: &Value) -> Option<u64> {
    use jsonschema_value::numeric::bignum::{Decimal, try_parse_bigint};
    const MAX: u64 = (1 << 53) - 1;
    let number = value.as_number()?;
    if let Some(n) = number.as_u64() {
        return (n <= MAX).then_some(n);
    }
    // Most integral decimal/exponent spellings fit the library's bounded
    // integer parser. Preserve contract semantics even beyond its digit budget.
    if let Some(integer) = try_parse_bigint(number) {
        let n = u64::try_from(integer).ok()?;
        return (n <= MAX).then_some(n);
    }
    let exact = Decimal::parse(number.as_str());
    if !exact.is_integer() {
        return None;
    }
    // Comparisons use the original decimal and never expand a large exponent.
    let mut low = 0u64;
    let mut high = MAX;
    while low <= high {
        let mid = low + (high - low) / 2;
        match exact.cmp(&Decimal::parse(&mid.to_string())) {
            std::cmp::Ordering::Equal => return Some(mid),
            std::cmp::Ordering::Greater => low = mid + 1,
            std::cmp::Ordering::Less => high = mid.checked_sub(1)?,
        }
    }
    None
}

pub const MAX_ENVELOPE_BYTES: usize = 8 * 1024 * 1024;
pub const CONFIG_SCHEMA: &str = "urn:emotion-ai:config:2026-12-08-v2";
const DRAFT: &str = "https://json-schema.org/draft/2020-12/schema";

struct Document {
    filename: &'static str,
    id: &'static str,
    digest: &'static str,
    bytes: &'static [u8],
}

impl Document {
    fn parse(&self, bytes: &[u8]) -> Result<Value, ContractError> {
        if sha256(bytes) != self.digest {
            return Err(registry_error(format!(
                "{}: schema digest mismatch",
                self.filename
            )));
        }
        let schema = strict_json::parse(bytes)?;
        if schema["$schema"] != DRAFT || schema["$id"] != self.id {
            return Err(registry_error(self.filename));
        }
        draft202012::meta::validate(&schema).map_err(registry_error)?;
        Ok(schema)
    }
}

const DOCUMENTS: &[Document] = &[
    Document {
        filename: "05_contracts.schema.json",
        id: "urn:emotion-ai:contracts:2026-12-08-v2",
        digest: "sha256:caa760b8c111957217d5bdcaf86e3e6c0d76259c0ed020f06f95e490ad553926",
        bytes: include_bytes!("../../../docs/05_contracts.schema.json"),
    },
    Document {
        filename: "06_reference_config.schema.json",
        id: CONFIG_SCHEMA,
        digest: "sha256:666c9126585d4140636adc974580109eb7b06a67b72accc059a22ccab20bfd79",
        bytes: include_bytes!("../../../docs/06_reference_config.schema.json"),
    },
    Document {
        filename: "08_core_payloads.schema.json",
        id: "urn:emotion-ai:payloads:2026-12-08-v2",
        digest: "sha256:593e066d467a7e4c53d057bc136d1fb1ed969988211c6992801fe7b075590494",
        bytes: include_bytes!("../../../docs/08_core_payloads.schema.json"),
    },
];

#[derive(Debug, Error)]
pub enum ContractError {
    #[error("invalid bundled schema registry: {0}")]
    Registry(String),
    #[error("input exceeds the 8 MiB limit")]
    TooLarge,
    #[error("unregistered schema ID or fragment")]
    UnknownSchema,
    #[error("Envelope schema ID differs from the expected record type")]
    UnexpectedSchema,
    #[error("schema document SHA-256 mismatch")]
    SchemaDigest,
    #[error("raw payload SHA-256 mismatch")]
    PayloadDigest,
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid protobuf Envelope: {0}")]
    Protobuf(#[from] prost::DecodeError),
    #[error("record kind differs from the registered schema fragment")]
    WrongKind,
    #[error("JSON Schema violation at {path}: {message}")]
    Schema { path: String, message: String },
    #[error("invalid field relationship: {0}")]
    Invariant(&'static str),
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn check_size(length: usize) -> Result<(), ContractError> {
    if length > MAX_ENVELOPE_BYTES {
        Err(ContractError::TooLarge)
    } else {
        Ok(())
    }
}

/// Read a size-bounded, duplicate-free JSON value without schema validation.
pub fn parse_bounded_json(bytes: &[u8]) -> Result<Value, ContractError> {
    check_size(bytes.len())?;
    Ok(strict_json::parse(bytes)?)
}

fn utc_date_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    let length = bytes.len();
    // RFC3339 also permits offsets, case-insensitive T/Z and leap seconds.
    (length == 20 || ((22..=30).contains(&length) && bytes[19] == b'.'))
        && bytes[10] == b'T'
        && bytes[length - 1] == b'Z'
        && bytes[..4] != *b"0000"
        && bytes[17..19] != *b"60"
        && OffsetDateTime::parse(text, &Rfc3339).is_ok()
}

struct RecordType {
    kind: String,
    digest: &'static str,
    validator: Validator,
}

pub struct Contracts {
    verbal_report_view: Validator,
    communication_intent: Validator,
    language_control: Validator,
    config: Validator,
    records: BTreeMap<String, RecordType>,
}

fn registry_error(error: impl std::fmt::Display) -> ContractError {
    ContractError::Registry(error.to_string())
}

impl Contracts {
    /// Pin every document, check its meta-schema, and compile only the published top-level types.
    pub fn new() -> Result<Self, ContractError> {
        let schemas = DOCUMENTS
            .iter()
            .map(|doc| Ok((doc, doc.parse(doc.bytes)?)))
            .collect::<Result<Vec<_>, ContractError>>()?;
        Self::compile(schemas)
    }

    fn compile(schemas: Vec<(&Document, Value)>) -> Result<Self, ContractError> {
        let mut builder = Registry::new();
        for (doc, schema) in &schemas {
            builder = builder
                .add(doc.id, schema.clone())
                .map_err(registry_error)?;
        }
        let registry = builder.prepare().map_err(registry_error)?;
        let options = draft202012::options()
            .offline()
            .with_registry(&registry)
            .should_validate_formats(true)
            .should_ignore_unknown_formats(false)
            .with_format("date-time", utc_date_time);
        let compile = |id: &str| options.build(&json!({"$ref": id})).map_err(registry_error);
        let config = compile(CONFIG_SCHEMA)?;
        let mut records = BTreeMap::new();
        for (doc, schema) in schemas
            .into_iter()
            .filter(|(doc, _)| doc.id != CONFIG_SCHEMA)
        {
            let choices = schema["oneOf"]
                .as_array()
                .ok_or_else(|| registry_error(doc.id))?;
            for choice in choices {
                let fragment = choice["$ref"]
                    .as_str()
                    .ok_or_else(|| registry_error(doc.id))?;
                let name = fragment
                    .strip_prefix("#/$defs/")
                    .ok_or_else(|| registry_error(fragment))?;
                let kind = schema["$defs"][name]["properties"]["kind"]["const"]
                    .as_str()
                    .ok_or_else(|| registry_error(fragment))?;
                let id = format!("{}{fragment}", doc.id);
                let validator = compile(&id)?;
                records.insert(
                    id,
                    RecordType {
                        kind: kind.into(),
                        digest: doc.digest,
                        validator,
                    },
                );
            }
        }
        let verbal_report_view =
            compile("urn:emotion-ai:payloads:2026-12-08-v2#/$defs/VerbalReportView")?;
        let communication_intent =
            compile("urn:emotion-ai:payloads:2026-12-08-v2#/$defs/CommunicationIntent")?;
        // Local control binds an admitted WorkerTask and CommunicationIntent.
        // Resolve nested shapes against the published v2 documents so limits,
        // field closure, and exact decimal rules match the transport schemas.
        let task = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/WorkerTask/properties";
        let intent = "urn:emotion-ai:payloads:2026-12-08-v2#/$defs/CommunicationIntent/properties";
        let mut fields = serde_json::Map::new();
        for key in [
            "identity",
            "state",
            "read_set",
            "task_id",
            "attempt_id",
            "model_artifact_id",
            "embodiment_epoch",
            "goal_epoch",
            "cancellation_generation",
        ] {
            fields.insert(key.into(), json!({"$ref":format!("{task}/{key}")}));
        }
        for key in ["task_sha256", "view_sha256", "intent_sha256"] {
            fields.insert(
                key.into(),
                json!({"$ref":format!("{task}/expected_output_schema_digest")}),
            );
        }
        for key in ["communication_intent_id", "recipient_refs"] {
            fields.insert(key.into(), json!({"$ref":format!("{intent}/{key}")}));
        }
        fields.insert(
            "sim_ms".into(),
            json!({"$ref":format!("{task}/valid_until_sim_time_ms")}),
        );
        fields.insert("cancelled".into(), json!({"type":"boolean"}));
        let required: Vec<_> = fields.keys().collect();
        let language_control = options
            .build(&json!({"type":"object","properties":fields,
            "required":required,"additionalProperties":false}))
            .map_err(registry_error)?;
        Ok(Self {
            language_control,
            config,
            records,
            verbal_report_view,
            communication_intent,
        })
    }

    /// A bounded nested value supplied as a standalone worker artifact.
    pub fn validate_verbal_report_view(&self, bytes: &[u8]) -> Result<Value, ContractError> {
        self.validate_nested(&self.verbal_report_view, bytes)
    }

    pub fn validate_communication_intent(&self, bytes: &[u8]) -> Result<Value, ContractError> {
        self.validate_nested(&self.communication_intent, bytes)
    }

    /// Exact, duplicate-free local admission snapshot for the language worker.
    pub fn validate_language_control(&self, bytes: &[u8]) -> Result<Value, ContractError> {
        self.validate_nested(&self.language_control, bytes)
    }

    fn validate_nested(&self, validator: &Validator, bytes: &[u8]) -> Result<Value, ContractError> {
        check_size(bytes.len())?;
        let value = strict_json::parse(bytes)?;
        validate_schema(validator, &value)?;
        Ok(value)
    }

    /// Expected fragment is supplied by the consuming RPC or artifact profile.
    pub fn validate_record(&self, expected: &str, bytes: &[u8]) -> Result<Value, ContractError> {
        let record = self
            .records
            .get(expected)
            .ok_or(ContractError::UnknownSchema)?;
        check_size(bytes.len())?;
        let payload = strict_json::parse(bytes)?;
        self.validate_value(record, &payload)?;
        Ok(payload)
    }

    fn validate_value(&self, record: &RecordType, value: &Value) -> Result<(), ContractError> {
        if value["kind"].as_str() != Some(&record.kind) {
            return Err(ContractError::WrongKind);
        }
        validate_schema(&record.validator, value)?;
        if record.kind == "core_structured_state" {
            semantics::core_state(value)?;
        }
        Ok(())
    }

    /// Validate a self-describing local fixture and return its registered fragment.
    pub fn validate_example(&self, bytes: &[u8]) -> Result<&str, ContractError> {
        check_size(bytes.len())?;
        let payload = strict_json::parse(bytes)?;
        self.validate_example_value(&payload)
    }

    fn validate_example_value(&self, payload: &Value) -> Result<&str, ContractError> {
        let kind = payload["kind"].as_str().ok_or(ContractError::WrongKind)?;
        let (id, record) = self
            .records
            .iter()
            .find(|(_, record)| record.kind == kind)
            .ok_or(ContractError::WrongKind)?;
        self.validate_value(record, payload)?;
        Ok(id)
    }

    pub fn validate_config(&self, bytes: &[u8]) -> Result<Value, ContractError> {
        check_size(bytes.len())?;
        let config = strict_json::parse(bytes)?;
        validate_schema(&self.config, &config)?;
        semantics::config(&config)?;
        Ok(config)
    }

    pub fn schema_digest(&self, id: &str) -> Result<&'static str, ContractError> {
        if let Some(doc) = DOCUMENTS.iter().find(|doc| doc.id == id) {
            return Ok(doc.digest);
        }
        self.records
            .get(id)
            .map(|record| record.digest)
            .ok_or(ContractError::UnknownSchema)
    }

    pub fn record_types(&self) -> impl Iterator<Item = (&str, &str)> {
        self.records
            .iter()
            .map(|(id, record)| (id.as_str(), record.kind.as_str()))
    }

    /// Check the actual wire size before decoding, including any unknown protobuf fields.
    /// On success the returned Envelope retains the exact JSON bytes received.
    pub fn decode_envelope(
        &self,
        expected: &str,
        wire: &[u8],
    ) -> Result<(Envelope, Value), ContractError> {
        check_size(wire.len())?;
        let envelope = Envelope::decode(wire)?;
        let payload = self.verify_envelope(expected, &envelope)?;
        Ok((envelope, payload))
    }

    /// For an already decoded Envelope. Configure the transport's maximum received size too.
    pub fn verify_envelope(
        &self,
        expected: &str,
        envelope: &Envelope,
    ) -> Result<Value, ContractError> {
        check_size(envelope.encoded_len())?;
        let record = self
            .records
            .get(expected)
            .ok_or(ContractError::UnknownSchema)?;
        if envelope.schema_id != expected {
            return Err(ContractError::UnexpectedSchema);
        }
        if envelope.schema_digest != record.digest {
            return Err(ContractError::SchemaDigest);
        }
        if envelope.payload_sha256 != sha256(&envelope.payload_utf8_json) {
            return Err(ContractError::PayloadDigest);
        }
        self.validate_record(expected, &envelope.payload_utf8_json)
    }
}

fn validate_schema(validator: &Validator, value: &Value) -> Result<(), ContractError> {
    validator
        .validate(value)
        .map_err(|error| ContractError::Schema {
            path: error.instance_path().to_string(),
            message: error.masked().to_string(),
        })
}
