use emo_contracts::{ContractError as Error, Contracts, Envelope, MAX_ENVELOPE_BYTES, sha256};
use prost::Message;
use serde_json::{Value, json};
use std::{process::Command, sync::LazyLock};

const EXAMPLES: &str = include_str!("../../../docs/07_example_records.jsonl");
const CONFIG: &[u8] = include_bytes!("../../../docs/06_reference_config.json");
const FRAME: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/PerceptionFrame";
const TASK: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/WorkerTask";
const DIGEST: &str = "sha256:caa760b8c111957217d5bdcaf86e3e6c0d76259c0ed020f06f95e490ad553926";
static REGISTRY: LazyLock<Contracts> = LazyLock::new(|| Contracts::new().unwrap());

fn frame() -> &'static [u8] {
    EXAMPLES.lines().next().unwrap().as_bytes()
}
fn envelope(bytes: &[u8]) -> Envelope {
    Envelope {
        schema_id: FRAME.into(),
        schema_digest: DIGEST.into(),
        payload_sha256: sha256(bytes),
        payload_utf8_json: bytes.into(),
    }
}

#[test]
fn all_documented_examples_and_pinned_schema_files() {
    for (schema, bytes) in [
        (
            "urn:emotion-ai:contracts:2026-12-08-v2",
            include_bytes!("../../../docs/05_contracts.schema.json").as_slice(),
        ),
        (
            "urn:emotion-ai:config:2026-12-08-v2",
            include_bytes!("../../../docs/06_reference_config.schema.json").as_slice(),
        ),
        (
            "urn:emotion-ai:payloads:2026-12-08-v2",
            include_bytes!("../../../docs/08_core_payloads.schema.json").as_slice(),
        ),
    ] {
        assert_eq!(REGISTRY.schema_digest(schema).unwrap(), sha256(bytes));
    }
    assert_eq!(REGISTRY.record_types().count(), 23);
    assert_eq!(EXAMPLES.lines().count(), 17);
    REGISTRY.validate_config(CONFIG).unwrap();
    for line in EXAMPLES.lines() {
        let id = REGISTRY.validate_example(line.as_bytes()).unwrap();
        REGISTRY.validate_record(id, line.as_bytes()).unwrap();
    }
}

#[test]
fn exact_sha256_includes_order_and_whitespace() {
    assert_eq!(
        sha256(b"abc"),
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let mut packet = envelope(frame());
    let original_payload = packet.payload_utf8_json.clone();
    let (round_tripped, _) = REGISTRY
        .decode_envelope(FRAME, &packet.encode_to_vec())
        .unwrap();
    assert_eq!(round_tripped.payload_utf8_json, original_payload);
    packet.payload_utf8_json.push(b' ');
    assert!(matches!(
        REGISTRY.verify_envelope(FRAME, &packet),
        Err(Error::PayloadDigest)
    ));
    packet.payload_sha256 = sha256(&packet.payload_utf8_json);
    REGISTRY.verify_envelope(FRAME, &packet).unwrap();
    packet.schema_digest = sha256(b"fragment");
    assert!(matches!(
        REGISTRY.verify_envelope(FRAME, &packet),
        Err(Error::SchemaDigest)
    ));
}

#[test]
fn full_schema_handles_and_expected_kind_are_independent_checks() {
    for unknown in [
        "https://127.0.0.1/schema",
        "file:///tmp/schema.json",
        "urn:emotion-ai:contracts:2026-12-08-v1#/$defs/PerceptionFrame",
        "urn:emotion-ai:payloads:2026-12-08-v2#/$defs/PerceptionFrame",
        "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/Identity",
        "urn:emotion-ai:contracts:2026-12-08-v2",
        "urn:emotion-ai:config:2026-12-08-v2",
    ] {
        assert!(matches!(
            REGISTRY.validate_record(unknown, frame()),
            Err(Error::UnknownSchema)
        ));
    }
    assert!(matches!(
        REGISTRY.verify_envelope(TASK, &envelope(frame())),
        Err(Error::UnexpectedSchema)
    ));
    let mut packet = envelope(frame());
    packet.schema_id = TASK.into();
    assert!(matches!(
        REGISTRY.verify_envelope(TASK, &packet),
        Err(Error::WrongKind)
    ));
}

#[test]
fn rejects_invalid_json_before_shape_validation() {
    for raw in [
        br#"{"kind":"x","kind":"y"}"#.as_slice(),
        br#"{"outer":[{"y":0,"\u0079":1}]}"#,
        br#"[NaN]"#,
        br#"{"x":Infinity}"#,
        br#"{"x":-Infinity}"#,
        br#"{"x":1e400}"#,
        b"{} {}",
        b"{\"a\":\"\xff\"}",
    ] {
        assert!(
            matches!(REGISTRY.validate_record(FRAME, raw), Err(Error::Json(_))),
            "{raw:?}"
        );
    }
}

#[test]
fn actual_wire_limit_includes_metadata_and_unknown_fields() {
    let mut packet = envelope(frame());
    // With a multi-megabyte payload its length prefix occupies four bytes.
    packet
        .payload_utf8_json
        .resize(MAX_ENVELOPE_BYTES - 512, b' ');
    let room = MAX_ENVELOPE_BYTES - packet.encoded_len();
    packet
        .payload_utf8_json
        .resize(packet.payload_utf8_json.len() + room, b' ');
    packet.payload_sha256 = sha256(&packet.payload_utf8_json);
    let mut wire = packet.encode_to_vec();
    assert_eq!(wire.len(), MAX_ENVELOPE_BYTES);
    REGISTRY.decode_envelope(FRAME, &wire).unwrap();
    // Field 5 varint, value 0. These extra bytes would disappear during protobuf decoding.
    wire.extend([0x28, 0]);
    assert!(matches!(
        REGISTRY.decode_envelope(FRAME, &wire),
        Err(Error::TooLarge)
    ));
    packet.payload_utf8_json.push(b' ');
    assert!(matches!(
        REGISTRY.verify_envelope(FRAME, &packet),
        Err(Error::TooLarge)
    ));
    assert!(matches!(
        REGISTRY.decode_envelope(FRAME, &[0x0a, 0xff]),
        Err(Error::Protobuf(_))
    ));
}

#[test]
fn utc_format_checks_calendar_and_profile() {
    let mut value: Value = serde_json::from_slice(frame()).unwrap();
    for valid in ["2000-02-29T10:59:59Z", "2024-02-29T10:59:59.123456789Z"] {
        value["clock"]["received_at"] = json!(valid);
        REGISTRY
            .validate_record(FRAME, &serde_json::to_vec(&value).unwrap())
            .unwrap();
    }
    for invalid in [
        "0000-01-01T00:00:00Z",
        "2100-02-29T00:00:00Z",
        "2024-04-31T00:00:00Z",
        "2024-01-01T24:00:00Z",
        "2024-01-01T00:00:00+00:00",
        "2024-01-01T00:00:00.1234567890Z",
        "2024-01-01T00:00:00.Z",
        "2016-12-31T23:59:60Z",
        "2024-01-01t00:00:00z",
    ] {
        value["clock"]["received_at"] = json!(invalid);
        assert!(
            matches!(
                REGISTRY.validate_record(FRAME, &serde_json::to_vec(&value).unwrap()),
                Err(Error::Schema { .. })
            ),
            "{invalid}"
        );
    }
}

#[test]
fn shape_version_and_safe_integer_boundaries() {
    let base: Value = serde_json::from_slice(frame()).unwrap();
    for (pointer, invalid) in [
        ("/source/source_seq", json!(9007199254740992_u64)),
        ("/record_id", json!(1)),
        ("/schema_version", json!(1)),
    ] {
        let mut bad = base.clone();
        *bad.pointer_mut(pointer).unwrap() = invalid;
        assert!(matches!(
            REGISTRY.validate_record(FRAME, &serde_json::to_vec(&bad).unwrap()),
            Err(Error::Schema { .. })
        ));
    }
    let mut bad = base;
    bad["unknown"] = json!(true);
    assert!(matches!(
        REGISTRY.validate_record(FRAME, &serde_json::to_vec(&bad).unwrap()),
        Err(Error::Schema { .. })
    ));
}

#[test]
fn semantic_checks_follow_structural_validation() {
    let config: Value = serde_json::from_slice(CONFIG).unwrap();
    for (pointer, invalid) in [
        ("/values/prior_weights/0", json!(0.14)),
        ("/latent/update_interval_ms/1", json!(999)),
        ("/learning/pretrain_split", json!([0.99, 0.009, 0.001])),
        ("/bindings/model_bundle_id", json!("unverified")),
    ] {
        let mut bad = config.clone();
        *bad.pointer_mut(pointer).unwrap() = invalid;
        assert!(
            matches!(
                REGISTRY.validate_config(&serde_json::to_vec(&bad).unwrap()),
                Err(Error::Invariant(_))
            ),
            "{pointer}"
        );
    }
    let mut state = EXAMPLES
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .find(|v| v["kind"] == "core_structured_state")
        .unwrap();
    // Equivalent integer representations in state pointers represent the same revision.
    state["workspace"]["source_state"]["state_revision"] = json!(0.0);
    REGISTRY
        .validate_example(&serde_json::to_vec(&state).unwrap())
        .unwrap();
    state["workspace"]["logical_sim_time_ms"] = json!(1);
    assert!(matches!(
        REGISTRY.validate_example(&serde_json::to_vec(&state).unwrap()),
        Err(Error::Invariant(_))
    ));
}

#[test]
fn cli_checks_bundled_examples_and_returns_failure_for_wrong_input() {
    let bin = env!("CARGO_BIN_EXE_emo-contracts");
    let smoke = Command::new(bin).arg("smoke").output().unwrap();
    assert!(smoke.status.success(), "{:?}", smoke.stderr);
    assert!(
        String::from_utf8(smoke.stdout)
            .unwrap()
            .contains("17 fixture envelopes verified")
    );
    let config = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/06_reference_config.json"
    );
    assert!(
        Command::new(bin)
            .args(["config", config])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !Command::new(bin)
            .args(["record", FRAME, config])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !Command::new(bin)
            .args(["verify", FRAME, config])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn decimals_do_not_round_into_valid_integers_or_bounds() {
    let original = std::str::from_utf8(frame()).unwrap();
    for number in [
        "9007199254740991.1",
        "9007199254740990.999",
        "9.007199254740990999e15",
        "1.00000000000000001",
        "1e-400",
    ] {
        let raw = original.replace(r#""source_seq":1"#, &format!(r#""source_seq":{number}"#));
        assert!(
            matches!(
                REGISTRY.validate_record(FRAME, raw.as_bytes()),
                Err(Error::Schema { .. })
            ),
            "{number}"
        );
    }
    let integer = original.replace(r#""source_seq":1"#, r#""source_seq":9007199254740991.0000"#);
    REGISTRY.validate_record(FRAME, integer.as_bytes()).unwrap();
}

fn core_state_example() -> Value {
    EXAMPLES
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .find(|v| v["kind"] == "core_structured_state")
        .unwrap()
}

#[test]
fn semantic_equalities_and_order_use_the_json_decimal() {
    let config: Value = serde_json::from_slice(CONFIG).unwrap();
    for (pointer, literal) in [
        ("/values/prior_weights/0", "0.1250000000000000001"),
        (
            "/values/weight_learning/min_weight",
            "0.0199999999999999999",
        ),
        (
            "/values/weight_learning/max_weight",
            "0.3500000000000000001",
        ),
        ("/performance_targets/core_p99_ms", "100.00000000000000001"),
        (
            "/performance_targets/core_deadline_ms",
            "100.00000000000000001",
        ),
        ("/latent/tau_s/0", "60.00000000000000001"),
        (
            "/learning/pretrain_long_stream_s",
            "21599.99999999999999999",
        ),
    ] {
        let mut bad = config.clone();
        *bad.pointer_mut(pointer).unwrap() = serde_json::from_str(literal).unwrap();
        assert!(
            matches!(
                REGISTRY.validate_config(&serde_json::to_vec(&bad).unwrap()),
                Err(Error::Invariant(_))
            ),
            "{pointer} {literal}"
        );
    }
    let mut state = core_state_example();
    state["value_formation"]["history_salience"]["body_balance"] =
        serde_json::from_str("1e-400").unwrap();
    assert!(matches!(
        REGISTRY.validate_example(&serde_json::to_vec(&state).unwrap()),
        Err(Error::Invariant(_))
    ));
}

#[test]
fn t01_stored_weights_round_trip_with_the_binary32_sum_tolerance() {
    use value_formation::{AXES, STORAGE_SUM_TOLERANCE, UNIFORM_WEIGHTS, update_weights};

    let update = update_weights(
        UNIFORM_WEIGHTS,
        [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        20,
        0,
        600_000,
    )
    .unwrap()
    .unwrap();
    let weights = update.after.map(f64::from);
    let error = (weights.iter().sum::<f64>() - 1.0).abs();
    assert!(error > 1e-9 && error <= STORAGE_SUM_TOLERANCE);

    let mut state = core_state_example();
    state["value_formation"]["empirical_status"] = json!("grounded_history");
    for (axis, weight) in AXES.into_iter().zip(weights) {
        state["value_formation"]["learned_weights"][axis] = json!(weight);
    }
    REGISTRY
        .validate_example(&serde_json::to_vec(&state).unwrap())
        .unwrap();

    let mut short_term = state.clone();
    short_term["current_value_weights"] = state["value_formation"]["learned_weights"].clone();
    assert!(matches!(
        REGISTRY.validate_example(&serde_json::to_vec(&short_term).unwrap()),
        Err(Error::Invariant(_))
    ));

    state["value_formation"]["learned_weights"]["body_balance"] =
        json!(weights[0] + 2.0 * STORAGE_SUM_TOLERANCE);
    assert!(matches!(
        REGISTRY.validate_example(&serde_json::to_vec(&state).unwrap()),
        Err(Error::Invariant(_))
    ));
}
