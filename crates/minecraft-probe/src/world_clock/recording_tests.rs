//! Outages are injected into the acquisition controller, without a game.
use super::*;
use std::{fs, future::pending, path::PathBuf};

fn stamp(ms: u64) -> Stamp {
    Stamp {
        ms,
        utc_ms: 1_700_000_000_000 + ms as i64,
    }
}
fn login() -> Packet {
    Packet::Login {
        entity: 1,
        dimension: "minecraft:overworld".into(),
        survival: true,
    }
}
fn time(game_time: u64) -> Packet {
    Packet::Time {
        game_time,
        updates: vec![],
    }
}
fn rx(seq: u64, packet: Packet) -> Rx {
    Rx {
        seq,
        batch: seq,
        index: 1,
        ecs: "1".into(),
        at: stamp(if seq < 9 { 1 } else { 1400 }),
        packet,
    }
}
fn prepare(label: &str) -> Result<(PathBuf, Recording, Trace, Cut)> {
    let dir = std::env::temp_dir().join(format!("clock-owner-{}-{label}", std::process::id()));
    fs::create_dir(&dir)?;
    let recording = Recording::new(&dir)?;
    recording.spawn(stamp(1));
    let mut trace = Trace::new(recording.clone());
    let world = "minecraft:overworld";
    for (i, packet) in [
        login(),
        Packet::Position([8.5, 200., 8.5]),
        Packet::Spawn(world.into(), [8, 200, 8]),
        Packet::Permission(0),
        Packet::Abilities([false; 4]),
        Packet::Health {
            hp: 20.,
            metadata: false,
        },
        Packet::Content {
            empty: vec![true; 46],
            carried_empty: true,
        },
        Packet::Time {
            game_time: 19,
            updates: vec![(world.into(), 777, 0., 1.)],
        },
        time(19),
    ]
    .into_iter()
    .enumerate()
    {
        trace.receive(rx(i as u64 + 1, packet));
    }
    recording.ok()?;
    let id = Account::offline(ACTOR).uuid().to_string();
    let c = Cut {
        index: 1,
        begin: stamp(1400),
        end: stamp(1400),
        watermark: 9,
        processed: 9,
        batch: 9,
        login: 1,
        time: 9,
        game_time: 19,
        position_seq: 2,
        hp: (6, 20.),
        ecs_hp: 20.,
        permission: 0,
        abilities: [false; 4],
        profile: ACTOR.into(),
        uuid: id.clone(),
        entity_uuid: id,
        ecs: "1".into(),
        entity: 1,
        survival: true,
        world: world.into(),
        position: [8.5, 200., 8.5],
        on_ground: true,
        menu: true,
        slots: vec![(7, true); 46],
        ecs_empty: vec![true; 46],
    };
    Ok((dir, recording, trace, c))
}
#[test]
fn bad_receipt_is_durable_even_when_the_next_value_recovers() -> Result<()> {
    for (label, bad, why) in [
        ("period", time(420), "nonperiodic"),
        ("jump", time(59), "missing periodic"),
        ("permission", Packet::Permission(1), "elevated permission"),
        (
            "health",
            Packet::Health {
                hp: 19.,
                metadata: true,
            },
            "health receipt",
        ),
        ("again", login(), "invalid login"),
    ] {
        let (dir, _rec, mut trace, c) = prepare(label)?;
        trace.receive(rx(10, bad));
        trace.receive(rx(11, Packet::Permission(0)));
        trace.receive(rx(12, time(39)));
        assert!(trace.page(stamp(1), 0, Some(c)).is_err());
        let fault: Aborted = serde_json::from_slice(&fs::read(dir.join("aborted.json"))?)?;
        assert_eq!(
            (fault.through, fault.processed, fault.published),
            (9, Some(10), 0)
        );
        assert!(fault.cause.contains(why));
        assert_eq!(
            fs::read_to_string(dir.join("receipts.jsonl"))?
                .lines()
                .count(),
            12
        );
        assert_eq!(trace.records.len(), 9);
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}
#[tokio::test]
async fn rejected_first_cut_never_requests_second_or_publishes() -> Result<()> {
    for i in 0..3 {
        let (dir, rec, trace, mut c) = prepare(&format!("cut-{i}"))?;
        match i {
            0 => c.game_time = 460,
            1 => c.permission = 1,
            _ => c.ecs_hp = 19.,
        }
        let mut attempts = 0;
        let mut published = 0;
        let result = rec
            .samples(
                async |_, from| {
                    attempts += 1;
                    trace.page(stamp(1), from, Some(c.clone()))
                },
                |_| {
                    published += 1;
                    Ok(())
                },
            )
            .await;
        assert!(result.is_err());
        assert_eq!((attempts, published), (1, 0));
        let fault: Aborted = serde_json::from_slice(&fs::read(dir.join("aborted.json"))?)?;
        assert!(!dir.join("aborted.tmp").exists());
        assert_eq!(fault.rejected_cut, Some(c));
        assert_eq!(fault.published, 0);
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}
#[tokio::test]
async fn cancelled_futures_keep_only_one_abort_and_the_unpublished_tail() -> Result<()> {
    for kind in [
        "unexpected session interruption",
        "disconnect deadline",
        "controller timeout",
        "early client exit",
    ] {
        let (dir, rec, mut trace, c) = prepare(kind)?;
        let page = trace.page(stamp(1), 0, Some(c))?;
        rec.publish(&page, |_| Ok(()))?;
        trace.receive(rx(10, Packet::Other));
        let deadline = Duration::from_millis(10);
        let result = match kind {
            "controller timeout" => rec.drive(deadline, pending(), pending()).await,
            "early client exit" => {
                rec.drive(deadline, pending(), async { Err(eyre!("{kind}")) })
                    .await
            }
            _ => {
                rec.drive(deadline, async { Err(eyre!("{kind}")) }, pending())
                    .await
            }
        };
        assert!(result.is_err());
        rec.fail("later cleanup error", None);
        let fault: Aborted = serde_json::from_slice(&fs::read(dir.join("aborted.json"))?)?;
        assert_eq!(fault.cause, kind);
        assert_eq!(
            (fault.through, fault.processed, fault.published),
            (10, Some(10), 9)
        );
        let log = fs::read_to_string(dir.join("receipts.jsonl"))?;
        assert_eq!(log.lines().count(), 10);
        assert_eq!(
            serde_json::from_str::<Rx>(log.lines().last().unwrap())?.seq,
            10
        );
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}
