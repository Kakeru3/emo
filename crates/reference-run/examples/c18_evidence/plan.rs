//! Each map key is a new database, except "peer" which shares "noted".
//! All inverse mappings are fixed by slot before any enrollment.
use reference_run::credit::{Profile, Reading, Step};
use std::collections::BTreeMap;

pub fn plans() -> BTreeMap<&'static str, Profile> {
    use Reading::*;
    use Step::*;
    let select = |exposed| Select { exposed };
    let mut main = Profile::experiment(false, false);
    main.schedule.retain(|(t, _)| *t <= 1100);
    main.schedule.extend([
        (1200, select(false)),
        (1300, Unknown),
        (60_000, Receive(NoCause)),
        (60_001, select(false)),
        (60_100, Receive(NoConfidence)),
        (60_200, select(true)),
        (60_300, Receive(Missing)),
    ]);
    for n in 2..=40 {
        let t = match n {
            2..=19 => 60_000 + n * 1000,
            20 => 599_000,
            21..=39 => 580_000 + n * 1000,
            _ => 1_201_000,
        };
        main.schedule
            .extend([(t - 100, select(n % 2 != 0)), (t, Receive(Regular))]);
        match n {
            20 => main.schedule.extend([
                (599_999, Advance),
                (600_000, Advance),
                (600_001, Alias),
                (600_002, Activity),
            ]),
            39 => main.schedule.push((1_200_000, Advance)),
            40 => main.schedule.push((t + 1, Advance)),
            _ => {}
        }
    }
    let mut cases = BTreeMap::from([("noted", main.clone()), ("control", main.clone())]);
    let mut peer = main.clone();
    peer.setup.fresh.agent = "peer".into();
    peer.schedule.truncate(3);
    cases.insert("peer", peer);
    let mut places = main.clone();
    places.places = [
        "fee00000-0000-4000-8000-000000000001",
        "01111111-0000-4000-8000-000000000002",
    ]
    .map(String::from);
    cases.insert("places", places);
    let mut names = main.clone();
    names.names.swap(0, 1);
    cases.insert("names", names);

    let mut gate = main.clone();
    gate.schedule.retain(|(t, _)| *t < 600_000);
    gate.schedule.extend([
        (600_000, select(false)),
        (600_100, Receive(Regular)),
        (600_200, select(false)),
        (600_300, Receive(Regular)),
    ]);
    cases.insert("gate", gate);

    let mut delayed = main.clone();
    delayed.schedule.retain(|(t, _)| *t <= 60_100);
    let mut early = delayed.clone();
    for (t, step) in &mut early.schedule {
        if *step == Receive(NoCause) || *t == 60_001 {
            *t -= 1;
        }
    }
    cases.insert("early", early);
    delayed.schedule.retain(|(t, _)| *t != 1300);
    cases.insert("gapless", delayed);

    for (label, dt, last) in [
        ("fast", 100, Regular),
        ("slow", 10_000, Regular),
        ("absent", 100, Missing),
    ] {
        let mut edge = main.clone();
        edge.initial_energy = 799;
        edge.schedule = vec![
            (100, select(false)),
            (200, Receive(Regular)),
            (200 + dt, select(false)),
            (200 + 2 * dt, Receive(last)),
        ];
        cases.insert(label, edge);
    }
    cases
}
