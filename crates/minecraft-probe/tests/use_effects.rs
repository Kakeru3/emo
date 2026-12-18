//! Ordinary, deterministic controls have no game or PG dependency. The
//! ignored integration test always runs and cold-reads a fresh full suite.
#[path = "../src/use_effects/contract.rs"]
mod contract;
#[path = "use_effects/mutations.rs"]
mod mutations;
#[path = "../src/use_effects/overlay/recorder.rs"]
mod recorder;
#[path = "../src/use_effects/audit/series.rs"]
mod series;
#[path = "../src/use_effects/audit/values.rs"]
mod values;

use contract::*;
use emo_minecraft_probe::hud::{ACTOR, Hud, Stack, hash};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const TOOL: &str = env!("CARGO_BIN_EXE_use-effects");
fn setup() -> (Assignment, Reading) {
    let slots: Vec<_> = (0..46)
        .map(|slot| Stack {
            slot,
            kind: (slot == 38).then(|| "minecraft:apple".into()),
            count: if slot == 38 { 3 } else { 0 },
            vanilla_patch: true,
            packet: 7,
        })
        .collect();
    let pre = Reading {
        hud: Hud {
            transfer: None,
            session: "azalea.12.234".into(),
            actor: ACTOR.into(),
            world: Some("minecraft:overworld".into()),
            entity: Some(2),
            login: Some(1),
            generation: 1,
            normal: true,
            known_death: false,
            survival: true,
            stamp_ms: 5000,
            watermark: 19,
            hp: Some((6, 20.)),
            hud: Some((6, 20., 9, 0.)),
            food_changed: Some(6),
            sky: Some(true),
            reach: Some([4.5, 3.]),
            inventory: Some(7),
            own_menu: true,
            main: Some(slots[38].clone()),
            offhand: Some(slots[45].clone()),
            hands_match_ecs: true,
            ordinary_use_signals: vec![],
        },
        profile: ACTOR.into(),
        uuid: uuid(ACTOR),
        entity_uuid: uuid(ACTOR),
        entity: 2,
        ecs: 7,
        position: [8.5, 200., 8.5],
        ground: true,
        angles: [0., -85.],
        permission: 0,
        powers: [false; 4],
        selected: 2,
        slots: Some(slots.clone()),
        ecs_slots: slots,
    };
    let a = Assignment {
        case: Case::Use,
        world: "w".into(),
        server_boot: "boot".into(),
        branch: "branch".into(),
        writer: 1,
        connection: hash(b"test connection"),
        nonce: "abcd0123456789abcd0123456789abcd".into(),
    };
    (a, pre)
}
#[test]
fn no_submission_when_prerequisites_are_unknown_or_changed() {
    let (mut a, p) = setup();
    let op = a.instructions(&p).unwrap().remove(0);
    let deny = |f: fn(&mut Reading)| {
        let mut changed = p.clone();
        f(&mut changed);
        assert!(op.recheck(&changed).is_err());
    };
    deny(|r| r.hud.known_death = true);
    deny(|r| r.hud.hud = None);
    deny(|r| r.hud.hud.as_mut().unwrap().2 = 20);
    deny(|r| r.hud.hp = None);
    deny(|r| r.hud.hp.as_mut().unwrap().1 = 0.);
    deny(|r| r.hud.generation += 1);
    deny(|r| r.permission = 1);
    deny(|r| r.powers[2] = true);
    deny(|r| r.hud.stamp_ms = 9000);
    deny(|r| r.hud.login = None);
    deny(|r| r.selected = 9);
    deny(|r| r.slots = None);
    deny(|r| r.ecs_slots[1].count = 2);
    deny(|r| r.slots.as_mut().unwrap().truncate(45));
    deny(|r| r.hud.main.as_mut().unwrap().vanilla_patch = false);
    deny(|r| r.hud.offhand.as_mut().unwrap().count = 1);
    deny(|r| r.hud.sky = Some(false));
    deny(|r| r.hud.reach = Some([9., 6.]));
    deny(|r| r.hud.session = "other".into());
    deny(|r| r.entity_uuid = "other".into());
    deny(|r| r.ground = false);
    deny(|r| r.angles[1] = -84.8);
    let mut rounded = p.clone();
    rounded.angles[1] = -85.05;
    a.instructions(&rounded).unwrap()[0]
        .recheck(&rounded)
        .unwrap();
    a.writer = 0;
    assert!(a.instructions(&p).is_err());
    a.writer = 1;
    a.case = Case::Full;
    let mut full = p;
    full.hud.hud.as_mut().unwrap().2 = 20;
    assert!(a.instructions(&full).unwrap().is_empty());
}

#[test]
fn independent_marker_and_release_bytes_and_one_shot() {
    let (mut a, p) = setup();
    a.case = Case::Interrupt;
    let instructions = a.instructions(&p).unwrap();
    assert_eq!(instructions.len(), 2);
    assert_eq!(instructions[1].operation, instructions[0].id);
    let body = wire(&ordinary(17, p.angles)).unwrap();
    let mut expected = vec![0, 17];
    expected.extend(0f32.to_be_bytes());
    expected.extend((-85f32).to_be_bytes());
    assert_eq!(body, expected);
    let bytes = wire(&marker(&a.nonce, &body).unwrap()).unwrap();
    assert_eq!(&bytes[..8], b"\x07emo:use");
    assert_eq!(
        &bytes[8..24],
        &[
            0xab, 0xcd, 1, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 1, 0x23, 0x45, 0x67, 0x89, 0xab,
            0xcd
        ]
    );
    let digest = bytes[24..]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert_eq!(digest, hash(&body));
    let mut local = Enqueue {
        id: instructions[0].id.clone(),
        admitted_ms: 5000,
        until_ms: 5500,
        at: p.clone(),
        e: 19,
        seq: 17,
        hand: "main".into(),
        events: vec![
            Event {
                ecs: 7,
                kind: "marker".into(),
                body: bytes,
                stamp_ms: 5001,
            },
            Event {
                ecs: 7,
                kind: "use".into(),
                body,
                stamp_ms: 5001,
            },
        ],
        finished_ms: 5002,
    };
    local.check(&instructions[0]).unwrap();
    local.events.swap(0, 1);
    assert!(local.check(&instructions[0]).is_err());
    let data = wire(&release()).unwrap();
    assert_eq!(data, [6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    local.events = vec![Event {
        ecs: 7,
        kind: "release".into(),
        body: data,
        stamp_ms: 5001,
    }];
    local.id = instructions[1].id.clone();
    local.seq = 0;
    local.check(&instructions[1]).unwrap();
    assert!(local.check(&instructions[0]).is_err());
    let end = End {
        post: p,
        trace: vec![],
        events: local.events,
    };
    assert_eq!(end.events.len(), 1);
}

fn check_copy(bytes: &[u8], digest: &str) -> Output {
    check_with(TOOL, bytes, digest)
}

fn check_with(tool: &str, bytes: &[u8], digest: &str) -> Output {
    let mut child = Command::new(tool)
        .args(["check-copy", digest])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn reject_wrong_envelope_and_unowned_mode_before_connect() {
    let out = check_copy(b"{}", &hash(b"other"));
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("external digest")
    );
    let out = check_copy(b"{}", &hash(b"{}"));
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("missing field")
    );
    let denied = Command::new(env!("CARGO_BIN_EXE_emo-minecraft-probe"))
        .env_clear()
        .args(["_use-effects", "25579", ACTOR])
        .output()
        .unwrap();
    assert!(
        !denied.status.success()
            && String::from_utf8_lossy(&denied.stderr).contains("private authority missing")
    );
}

fn output(args: &[&str]) -> Value {
    let out = Command::new(TOOL).args(args).output().unwrap();
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success(),
        "use-effects {args:?} exited {}",
        out.status
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn both_profiles_are_verified_at_the_source() {
    let (assignment, mut visitor) = setup();
    visitor.profile = VISITOR.into();
    visitor.hud.actor = VISITOR.into();
    visitor.position[0] = 11.5;
    assert!(assignment.instructions(&visitor).is_err());
    visitor.uuid = uuid(VISITOR);
    assert!(assignment.instructions(&visitor).is_err());
    visitor.entity_uuid = uuid(VISITOR);
    let op = assignment.instructions(&visitor).unwrap().remove(0);
    op.recheck(&visitor).unwrap();
    assert_eq!(food(&visitor), Some(9));
    assert_eq!(visitor.hud.food(), None);
    visitor.permission = 1;
    assert!(op.recheck(&visitor).is_err());
}

#[test]
fn local_deadlines_are_anchored_to_the_request() {
    use series::permit;
    for t in [700, 701, 702, 703] {
        permit(100, 103, t, None).unwrap();
    }
    for t in [0, 599, 699, 704, u64::MAX] {
        assert!(permit(100, 103, t, None).is_err());
    }
    assert!(permit(100, 99, 700, None).is_err());
    permit(100, 600, 1090, Some((110, 380))).unwrap();
    assert!(permit(100, 600, 1089, Some((110, 380))).is_err());
    assert!(permit(100, 600, 1090, Some((u64::MAX, 380))).is_err());
}

#[test]
fn value_change_requires_a_new_packet_even_with_a_later_repetition() {
    use series::Series;
    for (old, sample, e, change) in [
        (45, 194, 194, 194),
        (44, 200, 200, 200),
        (45, 194, 196, 195),
        (45, 194, 196, 196),
    ] {
        let mut s = Series::new(1, old, sample, e, 262, 6).unwrap();
        assert!(s.apply(change, 10).is_err());
    }
    let mut s = Series::new(1, 45, 194, 194, 262, 6).unwrap();
    assert_eq!(s.consistency([6, 10]), "MISSING");
    assert!(s.unchanged());
    let mut old = s.clone();
    old.apply(195, 6).unwrap();
    assert!(old.unchanged() && !old.single_change());
    assert_eq!(old.consistency([6, 10]), "CONTRADICTION");
    s.apply(195, 10).unwrap();
    s.apply(196, 10).unwrap();
    assert!(s.single_change());
    assert_eq!(s.first_change, Some(195));
    assert_eq!(s.carrier, 196);
    assert_eq!(s.consistency([6, 10]), "MATCH");
    s.apply(251, 6).unwrap();
    s.apply(252, 10).unwrap();
    assert_eq!(s.consistency([6, 10]), "CONTRADICTION");
}

#[test]
fn each_health_transition_needs_its_own_closed_write() {
    use series::{NutritionWrite, nutrition};
    let start = [6, 0];
    let intervened = [7, i64::from(2_f32.to_bits())];
    let meal = [11, i64::from(4.4_f32.to_bits())];
    let mut writes = [
        NutritionWrite {
            before: start,
            after: intervened,
            to_ms: 30,
        },
        NutritionWrite {
            before: intervened,
            after: meal,
            to_ms: 100,
        },
    ];
    let valid =
        |packets: &[(u64, u32, f32)]| nutrition((6, 0.), &writes, packets.iter().copied()).is_ok();
    let external = (30, 7, 2.);
    let own = (100, 11, 4.4);
    assert!(valid(&[(10, 6, 0.), external, external, own, own]));
    // A missing intermediate does not manufacture a fresh reception.
    assert!(valid(&[own]));
    for bad in [
        [(29, 7, 2.), external, own],
        [external, (99, 11, 4.4), own],
        [(99, 11, 4.4), own, own],
        [(30, 19, 2.), external, own],
        [external, (60, 6, 0.), own],
        [own, (105, 7, 2.), (110, 11, 4.4)],
        [(30, 7, 1.), external, own],
        [(20, 6, 1.), external, own],
        [external, own, (105, 11, 3.4)],
    ] {
        assert!(!valid(&bad), "{bad:?}");
    }
    assert!(nutrition((6, 1.), &writes, [own].into_iter()).is_err());
    writes[1].before[1] = i64::from(1_f32.to_bits());
    assert!(nutrition((6, 0.), &writes, [own].into_iter()).is_err());
    // The isolated D1 meal and W3 external-only change use the same rule.
    let isolated = [NutritionWrite {
        before: start,
        after: [10, i64::from(2.4_f32.to_bits())],
        to_ms: 100,
    }];
    for ms in [70, 99, 100, 101] {
        let packets = [(ms, 10, 2.4), (102, 10, 2.4)];
        assert_eq!(
            nutrition((6, 0.), &isolated, packets.into_iter()).is_ok(),
            ms >= 100
        );
    }
    assert!(nutrition((6, 0.), &writes[..1], std::iter::empty()).is_ok());
    assert!(nutrition((6, 0.), &[], [external].into_iter()).is_err());
}

#[test]
fn own_signals_keep_only_the_real_ordered_suffix() {
    use series::signals;
    let mut before = setup().1.hud;
    let row = |n| (n, "own_event_9".to_owned());
    before.ordinary_use_signals = (4..=19).map(row).collect();
    signals(&before, None).unwrap();
    let mut after = before.clone();
    after.watermark = 30;
    let allowed = |h: &Hud| signals(h, Some(&before)).is_ok();
    assert!(allowed(&after));
    after.ordinary_use_signals.drain(..2);
    assert!(!allowed(&after));
    after.ordinary_use_signals.extend([
        (21, "own_using_item".into()),
        (30, "own_using_cleared".into()),
    ]);
    assert!(allowed(&after));
    for (index, bad) in [
        (0, row(1)),
        (0, row(5)),
        (1, row(6)),
        (1, row(4)),
        (3, (9, "own_using_item".to_owned())),
        (15, (30, "observer".to_owned())),
        (15, row(31)),
    ] {
        let mut copy = after.clone();
        copy.ordinary_use_signals[index] = bad;
        assert!(!allowed(&copy));
    }
    after.ordinary_use_signals.insert(0, row(4));
    assert!(!allowed(&after));
}

#[test]
fn all_six_coordinate_windows_match_an_independent_ordering() {
    let mut accepted = 0;
    for mut code in 0..46656 {
        let coordinates: [u64; 6] = std::array::from_fn(|_| {
            let result = code % 6 + 1;
            code /= 6;
            result
        });
        let [login, field, pre, e, change, post] = coordinates;
        // A health packet cannot also be the Login packet. The sample
        // and enqueue may coincide. No value change may share E.
        let expected = coordinates.is_sorted() && login != field && e != change;
        let actual = series::Series::new(login, field, pre, e, post, 6)
            .and_then(|mut s| s.apply(change, 10))
            .is_ok();
        assert_eq!(actual, expected, "{coordinates:?}");
        accepted += usize::from(actual);
    }
    assert_eq!(accepted, 84);
}

#[test]
fn each_atomic_store_recheck_and_locked_stack_field_matters() {
    let bits = i64::from(2.4_f32.to_bits());
    let raw = [
        6, 0, 4, bits, 10, bits, 6, 0, 10, 0, 10, bits, 10, bits, 6, 0,
    ];
    assert_eq!(values::eat(&raw).unwrap(), [6, 10]);
    for i in 0..raw.len() {
        let mut copy = raw;
        copy[i] ^= 1;
        assert!(values::eat(&copy).is_err(), "eat field {i}");
    }
    assert!(values::eat(&raw[..15]).is_err());
    let external = [3, 6, 0, 10, i64::from(8_f32.to_bits())];
    assert_eq!(values::effect(&external, 3).unwrap(), [6, 10]);
    assert!(values::effect(&external, 0).is_err());
    let old = [1007, 0, 1, 99];
    let empty = [1007, 0, 0, 99];
    let raw = [&[2, 2][..], &old, &empty, &empty, &old, &empty].concat();
    assert_eq!(values::hand(&raw, 2, 99, 1, false).unwrap(), [1, 0]);
    for i in 0..raw.len() {
        let mut copy = raw.clone();
        copy[i] ^= 1;
        assert!(
            values::hand(&copy, 2, 99, 1, false).is_err(),
            "setter field {i}"
        );
    }
    assert!(values::hand(&raw, 2, 99, 1, true).is_err());
    let clear = [&[2, 2][..], &old, &empty].concat();
    assert!(values::hand(&clear, 2, 99, 1, true).is_ok());
}

#[test]
fn touching_boundaries_and_preexisting_writers_are_not_disjoint() {
    for (start, end) in [(1, 10), (1, 21), (11, 15), (20, 21), (20, 20)] {
        assert!(values::intervals(start, end, 10, 20).unwrap());
    }
    assert!(!values::intervals(1, 9, 10, 20).unwrap());
    assert!(!values::intervals(21, 25, 10, 20).unwrap());
    assert!(values::intervals(22, 21, 10, 20).is_err());
}

#[test]
fn duplicate_names_are_denied_before_deserialization() {
    for raw in [
        br#"{"claim":[{"id":"a","\u0069d":"a"}]}"#.as_slice(),
        br#"{"claim":[{"\u0069d":"b","id":"a"}]}"#,
        br#"{"generation":1,"generation":2}"#,
    ] {
        let out = check_copy(raw, &hash(raw));
        assert!(
            !out.status.success()
                && String::from_utf8_lossy(&out.stderr).contains("duplicate JSON field")
        );
    }
}

fn full_cases(result: &Value) {
    assert_eq!(result["mode"], "REFERENCE_ONLY");
    assert_eq!(result["suite"], "full");
    for key in [
        "confirmed",
        "teachers",
        "decisions",
        "learning",
        "prediction_inputs",
        "measurement_inputs",
    ] {
        assert_eq!(result[key], 0);
    }
    assert_eq!(result["credit"]["new_credit"], 0);
    let rows = result["cases"].as_array().unwrap();
    assert_eq!(rows.len(), 18);
    let mut ids = BTreeSet::new();
    for (i, (scenario, case)) in [
        ("meals", "prepare"),
        ("meals", "full"),
        ("meals", "interrupt"),
        ("meals", "use"),
        ("meals", "use"),
        ("meals", "use"),
        ("meals", "observe"),
        ("external", "prepare"),
        ("external", "full"),
        ("external", "interrupt"),
        ("external", "observe"),
        ("rival", "prepare"),
        ("rival", "use"),
        ("nearby", "prepare"),
        ("nearby", "wait"),
        ("nearby", "use"),
        ("control", "prepare"),
        ("control", "control"),
    ]
    .into_iter()
    .enumerate()
    {
        let r = &rows[i];
        let sent = matches!(case, "use" | "interrupt" | "control");
        assert_eq!(r["scenario"], scenario);
        assert_eq!(r["case"], case);
        assert_eq!(
            r["actor"],
            if matches!(i, 13 | 15) { VISITOR } else { ACTOR }
        );
        assert_eq!(r["uses_sent"], u64::from(sent));
        assert_eq!(r["releases"], u64::from(case == "interrupt"));
        assert_eq!(r["consumption"], if sent { "UNKNOWN" } else { "NOT_SENT" });
        assert!(r["receipt"].is_null());
        if scenario == "control" {
            assert!(r["audit"].is_null() && r["uses_received"].is_null());
        } else {
            assert_eq!(r["uses_received"], u64::from(sent));
            let stores = &r["audit"]["stores"];
            assert_eq!(stores["eaten"].is_array(), case == "use");
            assert_eq!(stores["assigned"].is_array(), case == "use");
        }
        let m = &r["measurement"];
        if matches!(i, 3..=5 | 12) {
            assert!(ids.insert(m["id"].as_str().unwrap()));
            assert_eq!(m["slot"][1], 1007);
            assert_eq!(m["slot"][4], 0);
            assert_eq!(m["slot"][5], 0);
            assert_eq!(
                m["slot"][2].as_i64().unwrap() - 1,
                m["slot"][3].as_i64().unwrap()
            );
            assert_eq!(m["food"].is_array(), i != 12);
        } else {
            assert!(m.is_null());
        }
    }
    assert_eq!(ids.len(), 4);
    for r in &rows[3..=4] {
        assert_eq!(
            r["audit"]["agreement"],
            json!({"food":"MATCH","slot":"MATCH"})
        );
        assert_eq!(r["controls"]["dropped"], "MISSING");
        assert_eq!(r["controls"]["released"], "MATCH");
        assert_eq!(r["controls"]["fresh_conflict"], "CONTRADICTION");
    }
    assert!(
        rows[3..=5]
            .iter()
            .any(|r| r["changes"]["slot_late"] == true)
    );
    assert_eq!(rows[5]["measurement"]["slot"][3], 0);
    assert_eq!(rows[6]["receiver"]["pre"]["main"]["count"], 0);
    assert_ne!(rows[5]["session"], rows[6]["session"]);
    let first = &rows[3]["audit"]["stores"];
    let external = &rows[9]["audit"]["stores"];
    assert_eq!(external["other_food"], first["eaten"]);
    assert_eq!(external["other_slot"], first["assigned"]);
    assert_eq!(rows[12]["measurement"]["missing_food"], "COMPETING_WRITER");
    assert_eq!(rows[12]["audit"]["agreement"]["food"], "COMPETING_WRITER");
    let audit = &rows[12]["audit"];
    let seen = &audit["health_after_writes"];
    assert_eq!(seen["after_eat"]["food"], audit["stores"]["eaten"][1]);
    if seen["intermediate"] != "MISSING" {
        assert_eq!(
            seen["intermediate"]["food"],
            audit["stores"]["other_food"][1]
        );
        assert!(seen["intermediate"]["seq"].as_u64() < seen["after_eat"]["seq"].as_u64());
    }
    assert_eq!(rows[12]["audit"]["stores"]["food_overlap"]["active_use"], 3);
    assert_eq!(rows[14]["route"], "NOT_SENT");
    assert_eq!(rows[15]["route"], "OTHER_ACTOR_AUDIT_ONLY");
    assert_eq!(rows[17]["route"], "NO_INSTRUMENTATION");
}

#[test]
#[ignore = "requires dedicated private game images, fresh worlds and PG17"]
fn all_registered_worlds_and_separate_cold_read() {
    let run = output(&["run"]);
    let path = run["run"].as_str().unwrap();
    let root = Path::new(path);
    let saved = Path::new(run["saved"].as_str().unwrap());
    assert!(!saved.starts_with(root));
    let digest = fs::read_to_string(saved).unwrap();
    let digest = digest.trim();
    let original = fs::read(root.join("proof.json")).unwrap();
    assert_eq!(hash(&original), digest);
    assert_eq!(run["digest"], digest);
    assert!(!root.join("pg/postmaster.pid").exists());
    let result = output(&["read", path, digest]);
    assert_eq!(result, run["outcome"]);
    assert!(!root.join("pg/postmaster.pid").exists());
    assert_eq!(fs::read(root.join("proof.json")).unwrap(), original);
    full_cases(&result);
    eprintln!("read {path} {digest}\n{result}");
    mutations::verify(&original);
}
