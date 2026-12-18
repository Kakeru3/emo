//! Structural controls run without a game. The ignored test always starts
//! both registered images and a new PG17, then uses a different reader process.
#[path = "../src/use_route/contract.rs"]
mod contract;
#[path = "use_route/mutations.rs"]
mod mutations;

use contract::*;
use emo_minecraft_probe::hud::{ACTOR, Hud, Stack, hash};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const TOOL: &str = env!("CARGO_BIN_EXE_use-route");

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
            hp: Some((5, 20.)),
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
        uuid: uuid(),
        entity_uuid: uuid(),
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
        case: Case::First,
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
        events: local.events,
    };
    assert_eq!(end.events.len(), 1);
}

fn check_copy(bytes: &[u8], digest: &str) -> Output {
    let mut child = Command::new(TOOL)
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
        .args(["_use-route", "25579", ACTOR])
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
        "use-route {args:?} exited {}",
        out.status
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
#[ignore = "requires new owner-only SSD worlds, instrumented and control Pumpkin, PG17"]
fn private_real_packets_cancel_and_cold_reconstruction() {
    let run = output(&["run"]);
    let path = run["run"].as_str().unwrap();
    let root = Path::new(path);
    let digest = fs::read_to_string(run["saved"].as_str().unwrap()).unwrap();
    let digest = digest.trim();
    assert_eq!(run["digest"], digest);
    assert!(!Path::new(run["saved"].as_str().unwrap()).starts_with(root));
    let original = fs::read(root.join("proof.json")).unwrap();
    assert_eq!(hash(&original), digest);
    assert!(!root.join("pg/postmaster.pid").exists());
    let result = output(&["read", path, digest]);
    assert_eq!(result, run["outcome"]);
    assert!(!root.join("pg/postmaster.pid").exists());
    assert_eq!(fs::read(root.join("proof.json")).unwrap(), original);
    assert_eq!(result["mode"], "REFERENCE_ONLY");
    assert_eq!(result["confirmed"], 0);
    assert_eq!(result["teachers"], 0);
    assert_eq!(result["credit"]["new_credit"], 0);
    let rows = result["cases"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    for (i, (case, route)) in [
        ("setup", "NOT_SENT"),
        ("full", "NOT_SENT"),
        ("interrupt", "INTERRUPTED"),
        ("first", "COMPLETION_BRANCH"),
        ("second", "COMPLETION_BRANCH"),
        ("setup", "NOT_SENT"),
        ("control", "NO_INSTRUMENTATION"),
    ]
    .into_iter()
    .enumerate()
    {
        let r = &rows[i];
        assert_eq!(r["case"], case);
        assert_eq!(r["route"], route);
        let send = u64::from(matches!(i, 2..=4 | 6));
        assert_eq!(r["uses_sent"], send);
        assert_eq!(
            r["uses_received"],
            if i < 5 { json!(send) } else { Value::Null }
        );
        assert_eq!(r["releases"], u64::from(i == 2));
        assert_eq!(
            r["consumption"],
            if send == 1 { "UNKNOWN" } else { "NOT_SENT" }
        );
        assert!(r["receipt"].is_null());
    }
    eprintln!("read {path} {digest}\n{result}");
    mutations::verify(&original);
}
