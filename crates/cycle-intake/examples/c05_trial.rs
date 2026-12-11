//! Create signed controlled-world observations and audit the ordinary operator's outputs.
use emo_contracts::{Contracts, sha256};
use emo_cycle_intake::{Result, evidence, input};
use serde_json::{Value, json};
use std::{env, fs, path::Path};
const LOC: &str = "overworld/0/65/0";
fn save(path: &Path, v: &Value) -> Result<()> {
    input::write_new(path, &serde_json::to_vec(v)?, 0o600)
}
fn load(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn prepare(out: &Path) -> Result<()> {
    fs::create_dir(out)?;
    let contracts = Contracts::new()?;
    let eye = input::keygen(&out.join("eye.pk8"))?;
    let skin = input::keygen(&out.join("skin.pk8"))?;
    let policy = sha256(b"c05.synthetic.private.block-and-own-damage.v1");
    let registry = json!({
        "profile":input::PROFILE, "agent":"resident", "branch":"life", "run":"c05",
        "world":"lab", "world_epoch":1, "world_boot":"lab-1", "perception_policy_digest":policy,
        "streams":{
            "eyes":{"boot":"eyes-1","ed25519_public_key":eye},
            "skin":{"boot":"skin-1","ed25519_public_key":skin}
        }
    });
    save(&out.join("registry.json"), &registry)?;
    let record = |id: &str, src: &str, seq: u64, step: u64, world_tick: u64, p: Value| {
        json!({
            "schema_version":2, "kind":"discrete_observation", "record_id":id,
            "identity":{"agent_id":"resident","branch_id":"life","run_id":"c05"},
            "source":{"source_id":src,"source_seq":seq,"source_boot_id":format!("{src}-1")},
            "clock":{
                "world_id":"lab", "world_epoch":1, "world_boot_id":"lab-1",
                "game_tick":world_tick, "world_sim_time_ms":world_tick*50, "core_step":step,"sim_time_ms":input::step_ms(step).unwrap(),
                "received_at":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros,true)
            },
            "payload":p,"perception_policy_digest":policy,"observation_evidence_ids":[]
        })
    };
    let write = |label: &str, src: &str, record: &Value| -> Result<()> {
        let f = out.join(format!("{label}.json"));
        let mut published = record.clone();
        if record["record_id"] == label {
            assert_eq!(record["observation_evidence_ids"], json!([]));
            let raw = out.join(format!("raw.{label}"));
            save(&raw, record)?;
            evidence::pack(
                &contracts,
                &out.join(if src == "eyes" { "eye.pk8" } else { "skin.pk8" }),
                &format!("raw.{label}"),
                &raw,
                &out.join(format!("{label}.capture")),
            )?;
            published = load(&raw)?;
            published["observation_evidence_ids"] = json!([format!("raw.{label}")]);
        }
        save(&f, &published)?;
        input::pack(
            &contracts,
            &out.join(if src == "eyes" { "eye.pk8" } else { "skin.pk8" }),
            &f,
            &out.join(format!("{label}.obs")),
        )
    };
    // One controlled world coordinate. Each signed observation uses the material actually
    // present before its transition. A delayed capture precedes all of the delivered changes.
    let mut block = "minecraft:stone";
    let mut change = |after: &'static str| {
        let before = std::mem::replace(&mut block, after);
        json!({"type":"block_change","position":{"dimension":"overworld","x":0,"y":65,"z":0},"before":before,"after":after})
    };
    write(
        "late",
        "eyes",
        &record("late", "eyes", 0, 0, 1, change("minecraft:air")),
    )?;
    let phases = ["minecraft:oak_planks", "minecraft:glass", "minecraft:stone"];
    for i in 1..=33 {
        let id = format!("cell.{i:02}");
        let value = record(
            &id,
            "eyes",
            i,
            u64::from(i > 15),
            i + 1,
            change(phases[(i as usize - 1) % 3]),
        );
        write(&id, "eyes", &value)?;
        if i == 1 {
            let mut wrong = value.clone();
            wrong["identity"]["run_id"] = json!("elsewhere");
            write("foreign", "eyes", &wrong)?;
            write("wrong-signer", "skin", &value)?;
            let mut same_id = value.clone();
            same_id["source"] =
                json!({"source_id":"skin","source_seq":99,"source_boot_id":"skin-1"});
            write("id-collision", "skin", &same_id)?;
            let mut bad = fs::read(out.join("cell.01.obs"))?;
            bad[12] ^= 1;
            input::write_new(&out.join("corrupt.obs"), &bad, 0o600)?;
            let mut conflicting = value;
            conflicting["payload"]["after"] = json!("minecraft:dirt");
            write("conflict", "eyes", &conflicting)?;
        }
    }
    write(
        "future",
        "eyes",
        &record(
            "future",
            "eyes",
            34,
            3,
            250,
            change("minecraft:diamond_block"),
        ),
    )?;
    let mut health = 1.;
    for (i, (t, amount)) in [(70, 0.125), (70, 0.25)].into_iter().enumerate() {
        let before = health;
        health -= amount;
        let id = format!("impact.{}", i + 1);
        write(
            &id,
            "skin",
            &record(
                &id,
                "skin",
                i as u64 + 1,
                1,
                t,
                json!({"type":"damage","subject_ref":"resident","health_change_fraction":health-before,"observed_cause":null}),
            ),
        )?;
    }
    let mut plain = record(
        "direct",
        "skin",
        73,
        0,
        15,
        json!({"type":"damage","subject_ref":"resident","health_change_fraction":-0.01,"observed_cause":null}),
    );
    let mut valid_future = plain.clone();
    valid_future["record_id"] = json!("clock.valid");
    valid_future["source"]["source_seq"] = json!(75);
    valid_future["clock"]["core_step"] = json!(2);
    valid_future["clock"]["sim_time_ms"] = json!(200);
    write("clock.valid", "skin", &valid_future)?;
    let mut missing = plain.clone();
    missing["observation_evidence_ids"] = json!(["never.observed.15"]);
    write("missing-link", "skin", &missing)?;
    let mut wrong_target = plain.clone();
    wrong_target["observation_evidence_ids"] = json!(["raw.impact.1"]);
    write("foreign-link", "skin", &wrong_target)?;
    plain["observation_evidence_ids"] = json!([]);
    write("empty-link", "skin", &plain)?;
    let mut source = plain.clone();
    source["clock"]["core_step"] = json!(1);
    source["clock"]["sim_time_ms"] = json!(100);
    save(&out.join("wrong-time.raw"), &source)?;
    evidence::pack(
        &contracts,
        &out.join("skin.pk8"),
        "captured.step.1",
        &out.join("wrong-time.raw"),
        &out.join("wrong-time.capture"),
    )?;
    let mut timed = plain.clone();
    timed["observation_evidence_ids"] = json!(["captured.step.1"]);
    write("wrong-time", "skin", &timed)?;
    save(&out.join("direct.raw"), &plain)?;
    evidence::pack(
        &contracts,
        &out.join("skin.pk8"),
        "late.primary",
        &out.join("direct.raw"),
        &out.join("after-receipt.capture"),
    )?;
    let mut wrong = plain.clone();
    wrong["identity"]["agent_id"] = json!("different");
    save(&out.join("foreign.raw"), &wrong)?;
    evidence::pack(
        &contracts,
        &out.join("skin.pk8"),
        "foreign",
        &out.join("foreign.raw"),
        &out.join("foreign.capture"),
    )?;
    let mut wrong_value = plain.clone();
    wrong_value["payload"]["health_change_fraction"] = json!(-0.9);
    save(&out.join("different-value.raw"), &wrong_value)?;
    evidence::pack(
        &contracts,
        &out.join("skin.pk8"),
        "different.value",
        &out.join("different-value.raw"),
        &out.join("different-value.capture"),
    )?;
    let mut indirect = plain.clone();
    indirect["observation_evidence_ids"] = json!(["different.value"]);
    write("wrong-payload", "skin", &indirect)?;
    let mut other = plain.clone();
    other["source"] = json!({"source_id":"eyes","source_boot_id":"eyes-1","source_seq":73});
    save(&out.join("other-source.raw"), &other)?;
    evidence::pack(
        &contracts,
        &out.join("eye.pk8"),
        "different.source",
        &out.join("other-source.raw"),
        &out.join("other-source.capture"),
    )?;
    indirect["observation_evidence_ids"] = json!(["different.source"]);
    write("wrong-source", "skin", &indirect)?;
    let mut old_boot = plain.clone();
    old_boot["source"]["source_boot_id"] = json!("skin-old");
    save(&out.join("old-boot.raw"), &old_boot)?;
    evidence::pack(
        &contracts,
        &out.join("skin.pk8"),
        "obsolete.boot",
        &out.join("old-boot.raw"),
        &out.join("old-boot.capture"),
    )?;
    let mut hypothesis = plain.clone();
    hypothesis["kind"] = json!("imagined");
    save(&out.join("hypothetical.raw"), &hypothesis)?;
    // The ordinary packer refuses this input. Use the registered key directly
    // to exercise admission of schema-invalid despite authentic signed bytes.
    let private = fs::read(out.join("skin.pk8"))?;
    let key = ring::signature::Ed25519KeyPair::from_pkcs8(&private).unwrap();
    let label = b"hypothesis";
    let body = [
        &(label.len() as u16).to_be_bytes()[..],
        label,
        &fs::read(out.join("hypothetical.raw"))?,
    ]
    .concat();
    let signature = key.sign(
        &[
            &b"emo.reference.observation-cycle/signed-primary-capture/v1\0"[..],
            &body,
        ]
        .concat(),
    );
    input::write_new(
        &out.join("hypothetical.capture"),
        &[signature.as_ref(), &body].concat(),
        0o600,
    )?;
    let mut alternate = fs::read(out.join("raw.impact.1"))?;
    alternate.push(b'\n');
    input::write_new(&out.join("alternate.raw"), &alternate, 0o600)?;
    evidence::pack(
        &contracts,
        &out.join("skin.pk8"),
        "raw.impact.1",
        &out.join("alternate.raw"),
        &out.join("alternate.capture"),
    )?;
    let mut changed = load(&out.join("raw.impact.1"))?;
    changed["payload"]["health_change_fraction"] = json!(-0.375);
    save(&out.join("conflicting.raw"), &changed)?;
    evidence::pack(
        &contracts,
        &out.join("skin.pk8"),
        "raw.impact.1",
        &out.join("conflicting.raw"),
        &out.join("conflicting.capture"),
    )?;
    Ok(())
}
fn string_ids(v: &Value) -> Vec<&str> {
    v["state"]["observations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap())
        .collect()
}
fn check(root: &Path) -> Result<()> {
    let paths = |db: &str, c: i32| root.join(format!("{db}/cold-{c}.json"));
    let first: Vec<String> = ["impact.1", "impact.2"]
        .into_iter()
        .map(String::from)
        .chain((1..=30).map(|n| format!("cell.{n:02}")))
        .collect();
    let packets = root.join("packets");
    for (id, step, ms) in [
        ("late", 0, 0),
        ("cell.01", 0, 0),
        ("cell.15", 0, 0),
        ("cell.16", 1, 100),
        ("cell.33", 1, 100),
        ("impact.1", 1, 100),
        ("impact.2", 1, 100),
        ("future", 3, 300),
    ] {
        let clock = load(&packets.join(format!("raw.{id}")))?["clock"].clone();
        assert_eq!(clock["core_step"], step);
        assert_eq!(clock["sim_time_ms"], ms);
    }
    let a = load(&paths("forward", 1))?;
    assert_eq!(a["state"]["known_blocks"][LOC]["linked_observations"], 30);
    assert_eq!(string_ids(&a), first);
    assert_eq!(
        a["state"]["latest_own_damage"]["health_change_fraction"],
        -0.25
    );
    assert_eq!(
        a["state"]["known_blocks"][LOC]["material"],
        "minecraft:stone"
    );
    let mut hashes = Vec::new();
    for cycle in 0..=4 {
        let left = load(&paths("forward", cycle))?;
        let right = load(&paths("reverse", cycle))?;
        assert_eq!(left, right);
        for db in ["forward", "reverse", "changed"] {
            let cold = load(&paths(db, cycle))?;
            let warm = load(&root.join(format!("{db}/warm-{cycle}.json")))?;
            assert_eq!(cold, warm);
            assert_eq!(cold["state"]["logical_ms"], cycle * 100);
            assert_eq!(cold["verified_frames"], cycle + 1);
        }
        hashes.push(left["state_sha256"].clone());
    }
    let b = load(&paths("forward", 2))?;
    assert_eq!(b["state"]["known_blocks"][LOC]["linked_observations"], 33);
    assert_eq!(string_ids(&b), ["late", "cell.31", "cell.32", "cell.33"]);
    assert_eq!(b["state"]["known_blocks"][LOC]["event"], "cell.33");
    let c = load(&paths("forward", 3))?;
    assert_eq!(c["state"]["known_blocks"][LOC]["linked_observations"], 34);
    assert_eq!(string_ids(&c), ["future"]);
    assert_eq!(
        c["state"]["known_blocks"][LOC]["material"],
        "minecraft:diamond_block"
    );
    assert!(string_ids(&load(&paths("forward", 4))?).is_empty());
    let changed = load(&paths("changed", 1))?;
    assert_ne!(a["state_sha256"], changed["state_sha256"]);
    assert_eq!(
        changed["state"]["latest_own_damage"]["health_change_fraction"],
        -0.125
    );
    let h = |db: &str| load(&root.join(format!("{db}/history.json")));
    for db in ["forward", "reverse", "changed"] {
        let actual = h(db)?;
        let arrivals = actual["arrival"].as_array().unwrap();
        let a = arrivals.iter().find(|r| r["record"] == "cell.01").unwrap();
        let duplicate_log = fs::read_to_string(root.join(db).join("duplicates.jsonl"))?;
        let duplicate_lines = duplicate_log.lines().collect::<Vec<_>>();
        assert_eq!(duplicate_lines.len(), 2);
        for line in duplicate_lines {
            let v: Value = serde_json::from_str(line)?;
            assert_eq!(v["duplicate"], true);
            assert_eq!(v["ingest_sequence"], a["receive_sequence"]);
            assert_eq!(v["signed_sha256"], a["signed_sha256"]);
        }
        for cycle in 1..=4 {
            let frame = load(&paths(db, cycle))?;
            for event in frame["state"]["observations"].as_array().unwrap() {
                let id = event["id"].as_str().unwrap();
                let raw = load(&root.join("packets").join(format!("raw.{id}")))?;
                let signed = fs::read(root.join("packets").join(format!("{id}.obs")))?;
                assert_eq!(event["signed_sha256"], sha256(&signed));
                assert_eq!(event["source_ms"], raw["clock"]["sim_time_ms"]);
                assert_eq!(event["game_tick"], raw["clock"]["game_tick"]);
                assert_eq!(event["world_ms"], raw["clock"]["world_sim_time_ms"]);
                let step = raw["clock"]["core_step"].as_u64().unwrap();
                assert_eq!(raw["clock"]["sim_time_ms"], step * 100);
                assert!(step <= cycle as u64);
                let evidence_id = format!("raw.{id}");
                assert_eq!(event["evidence_ids"][0], evidence_id);
                let archived = fs::read(
                    root.join(db)
                        .join("cold-captures")
                        .join(format!("{id}.capture")),
                )?;
                assert_eq!(
                    event["verified_evidence_sha256"][&evidence_id],
                    sha256(&archived)
                );
                let payload = &raw["payload"];
                if payload["type"] == "damage" {
                    assert_eq!(
                        event["change"]["health_change_fraction"],
                        payload["health_change_fraction"]
                    )
                } else {
                    assert_eq!(event["change"]["after"], payload["after"]);
                    assert_eq!(event["change"]["before"], payload["before"]);
                }
            }
        }
    }
    for db in ["forward", "reverse", "changed"] {
        let file = fs::read_to_string(root.join(db).join("cold-captures.jsonl"))?;
        let mut ids = std::collections::BTreeSet::new();
        for line in file.lines() {
            let archived: Value = serde_json::from_str(line)?;
            let id = archived["evidence_id"].as_str().unwrap();
            let original = load(&root.join("packets").join(id))?;
            assert_eq!(archived["primary"], original);
            let name = original["record_id"].as_str().unwrap();
            let signed = fs::read(
                root.join(db)
                    .join("cold-captures")
                    .join(format!("{name}.capture")),
            )?;
            assert_eq!(archived["signed_sha256"], sha256(&signed));
            assert!(ids.insert(id.to_owned()));
        }
        assert_eq!(ids.len(), 37);
    }
    let f = h("forward")?;
    let r = h("reverse")?;
    assert_eq!(f["arrival"].as_array().unwrap().len(), 37);
    assert_eq!(r["arrival"][0]["record"], "future");
    assert_eq!(f["arrival"][0]["record"], "cell.01");
    for h in [&f, &r, &h("changed")?] {
        let rows = h["arrival"].as_array().ok_or("missing arrival rows")?;
        assert_eq!(rows.len(), 37);
        assert!(rows.iter().all(|r| r["applied_revision"].is_number()));
        let original = &rows.iter().find(|r| r["record"] == "late").unwrap();
        assert_eq!(original["applied_revision"], 3);
        for cut in h["admissions"].as_array().unwrap() {
            assert!(cut["normalized"].as_array().unwrap().len() <= 32);
        }
    }
    println!(
        "{}",
        json!({
            "design":"emotion-ai-2026-12-08-v2","schema_version":2,"test":"C05", "profile":"REFERENCE_ONLY",
            "same_membership_databases":2, "different_admission_databases":1,
            "clock":"sim_time_ms == core_step * 100","admissions_forward":[32,4,1,0],"verified_source_clocks_per_database":37,"replayed_frames":15, "same_commit_chain_sha256":hashes,
            "arrival_orders_differ":true,"same_admission_frames_identical":5,
            "different_membership_changes_state":true,"distinct_inputs_per_database":37,
            "source_seed":"no sampled choices; shared generated public-key registration and identical signed source bytes",
            "observed_damage":-0.25,"observed_block":"minecraft:diamond_block",
            "subjective_experience_verdict":"not_determined"
        })
    );
    Ok(())
}
fn main() -> Result<()> {
    let a = env::args().collect::<Vec<_>>();
    match a.as_slice() {
        [_, cmd, dir] if cmd == "prepare" => prepare(Path::new(dir)),
        [_, cmd, dir] if cmd == "check" => check(Path::new(dir)),
        _ => Err("use prepare NEW_DIR or check RUN_DIR".into()),
    }
}
