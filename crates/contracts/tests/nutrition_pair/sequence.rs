use super::fixture::*;
use emo_contracts::nutrition_pair::*;
use serde_json::json;

fn mark(f: &mut Fixture, order: u64) -> &mut Row {
    f.rows.iter_mut().find(|row| row.at.order == order).unwrap()
}

fn exit_ns(f: &mut Fixture, ns: u64) {
    f.reference.window.exit.ns = ns;
    mark(f, 2040).at.ns = ns;
}

fn probe_ns(f: &mut Fixture, index: usize, ns: u64) {
    let boundary = &mut f.reference.window.opportunities[index].boundary;
    boundary.at.ns = ns;
    let order = boundary.at.order;
    mark(f, order).at.ns = ns;
}

#[test]
fn elapsed_ns_boundary_and_no_replacement_after_failure() {
    let base = Fixture::default();
    let end = base.reference.window.exit.ns;
    let threshold = base.reference.window.submitted.ns + 3_600_000_000;
    let ok = base.check().unwrap();
    for (ns, expected) in [
        (end - 1, Ok(ok)),
        (end, Ok(ok)),
        (end + 1, Err(Issue::WindowOrOrder)),
        (threshold - 1, Err(Issue::WindowOrOrder)),
        (0, Err(Issue::WindowOrOrder)),
    ] {
        let mut f = base.clone();
        exit_ns(&mut f, ns);
        assert_eq!(f.check(), expected);
    }
    for (ns, expected) in [
        (threshold - 1, Err(Issue::WindowOrOrder)),
        (threshold, Ok(ok)),
        (threshold + 1, Ok(ok)),
    ] {
        let mut f = base.clone();
        probe_ns(&mut f, 1, ns);
        assert_eq!(f.check(), expected);
    }
    let mut failed = base.clone();
    probe_ns(&mut failed, 0, threshold);
    probe_ns(&mut failed, 1, threshold + 1);
    assert_eq!(failed.check(), Err(Issue::MissingObservation));
    let mut omitted = base.clone();
    omitted.rows.retain(|r| r.at.order != 2020);
    assert_eq!(omitted.check(), Err(Issue::WindowOrOrder));
    let mut swapped = base.clone();
    let id = Some("another-frame".to_owned());
    swapped.reference.window.opportunities[1].frame_id = id.clone();
    mark(&mut swapped, 2030).event = Event::Read {
        cut: 201,
        frame_id: id,
    };
    assert_eq!(swapped.check(), Err(Issue::Reference));
    println!("45 s and 3.6 s at ±1 ns, reversed exit, failed/omitted/substituted reads");
}

#[test]
fn same_nanosecond_requires_actual_order_and_unbroken_domain() {
    let base = Fixture::default();
    let mut f = base.clone();
    mark(&mut f, 1970).at.order = 1962;
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    let mut f = base.clone();
    mark(&mut f, 1970).at.ns -= 1;
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    let mut f = base.clone();
    f.rows.retain(|r| r.at.order != 1700);
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    let mut f = base.clone();
    f.reference.window.submit = None;
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    let mut f = base.clone();
    f.rows.retain(|r| r.at.order != 1961);
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    let mut f = base.clone();
    f.reference.window.submit.as_mut().unwrap().cut = 194;
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));

    for order in [1941, 1961, 2020, 2030] {
        let mut f = base.clone();
        match &mut mark(&mut f, order).event {
            Event::Before { cut, .. } | Event::Submit { cut, .. } | Event::Read { cut, .. } => {
                *cut -= 1
            }
            _ => unreachable!(),
        }
        assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    }
    for event in [Event::Break, Event::Login { sequence: 198 }] {
        let mut f = base.clone();
        mark(&mut f, 1980).event = event;
        assert_eq!(f.check(), Err(Issue::Discontinuity));
    }
    for index in 0..6 {
        let mut f = base.clone();
        let d = &mut mark(&mut f, 1990).domain;
        match index {
            0 => d.host += 1,
            1 => d.host_boot += 1,
            2 => d.monotonic_clock += 1,
            3 => d.connection += 1,
            4 => d.life += 1,
            _ => d.embodiment_epoch += 1,
        }
        assert_eq!(f.check(), Err(Issue::Discontinuity));
    }
    let mut f = base.clone();
    f.scope.agent_id = "other".into();
    assert_eq!(f.check(), Err(Issue::Discontinuity));
    for order in [1941, 1961] {
        for index in 0..4 {
            let mut f = base.clone();
            let s = match &mut mark(&mut f, order).event {
                Event::Before { selection, .. } | Event::Submit { selection, .. } => selection,
                _ => unreachable!(),
            };
            match index {
                0 => s.survival = false,
                1 => s.main_hand = false,
                2 => s.selected_slot = 37,
                _ => s.offhand_empty = false,
            }
            assert_eq!(f.check(), Err(Issue::Discontinuity));
        }
    }
    println!("order/cut/E/gap/login, 6 domain changes, scope and 8 selection failures");
}

#[test]
fn checked_bounds_without_allocating_by_sequence_or_time() {
    let mut f = Fixture::default();
    for seq in [0, 9_007_199_254_740_991, 9_007_199_254_740_992, u64::MAX] {
        f.reference.window.login.cut = seq;
        mark(&mut f, 1).event = Event::Login { sequence: seq };
        assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    }
    let mut f = Fixture::default();
    f.reference.window.start.ns = u64::MAX;
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    let mut f = Fixture::default();
    f.rows.resize(65_537, f.rows[0].clone());
    assert_eq!(f.check(), Err(Issue::Limit));
    println!("4 login boundaries, impossible ns interval and 65,537 projected rows");
}

// Move E and F directly after P, preserving independent stamps and cuts.
fn earlier_submit(f: &mut Fixture) {
    let mut e = mark(f, 1961).clone();
    let mut end = mark(f, 1962).clone();
    f.rows
        .retain(|r| !matches!(r.event, Event::Submit { .. } | Event::Submitted));
    if let Event::Submit { cut, .. } = &mut e.event {
        *cut = 194;
    }
    e.at.order = 1942;
    end.at.order = 1943;
    f.reference.window.submit = Some(Boundary { at: e.at, cut: 194 });
    f.reference.window.submitted = end.at;
    let pos = f.rows.iter().position(|r| r.at.order == 1950).unwrap();
    f.rows.splice(pos..pos, [e, end]);
}

#[test]
fn h4_equality_before_submit_and_real_change_before_reissue() {
    // First build a complete valid projection for each cut. Then alter just
    // the number of the first changed packet to equal the processed upper.
    for (carrier, cut, offset) in [(45, 194, 0), (44, 200, 6)] {
        let mut f = Fixture::default();
        earlier_submit(&mut f);
        for row in &mut f.rows {
            match &mut row.event {
                Event::Login { sequence } | Event::Receive { sequence, .. } => *sequence += offset,
                Event::Before { cut, .. } | Event::Submit { cut, .. } | Event::Read { cut, .. } => {
                    *cut += offset
                }
                _ => (),
            }
        }
        let w = &mut f.reference.window;
        w.login.cut += offset;
        w.before.cut = cut;
        w.submit.as_mut().unwrap().cut = cut;
        for probe in &mut w.opportunities {
            probe.boundary.cut += offset;
        }
        *f.packet(45 + offset) = Packet::Other;
        *f.packet(carrier) = Packet::Food(6);
        *f.packet(cut + 1) = Packet::Food(10);
        let i = f.edit("i");
        i["before"]["food_carrier"] = json!(carrier);
        i["before"]["hand_carrier"] = json!(46 + offset);
        i["before"]["cut"] = json!(cut);
        i["after"]["food_carrier"] = json!(200 + offset);
        i["after"]["hand_carrier"] = json!(199 + offset);
        i["after"]["cut"] = json!(201 + offset);
        f.refresh_blobs();
        assert_eq!(f.check().unwrap().comparison.nutrition_delta, Some(0.15));
        mark(&mut f, 1950).event = Event::Receive {
            sequence: cut,
            packet: Packet::Food(10),
        };
        assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    }
    for seq in [195, 196] {
        let mut f = Fixture::default();
        *f.packet(seq) = Packet::Food(10);
        assert_eq!(f.check(), Err(Issue::WindowOrOrder));
        let mut f = Fixture::default();
        *f.packet(seq) = hand(&f.reference.operation, 2);
        assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    }
    println!(
        "45/194/194, 44/200/200 and 4 pre-submit changes rejected, 194<195 and 200<201 ordered"
    );
}

#[test]
fn no_change_round_trip_full_hunger_loss_and_unavailable_hand() {
    let base = Fixture::default();
    for seq in [45, 46, 199] {
        let mut f = base.clone();
        *f.packet(seq) = Packet::Other;
        assert_eq!(f.check(), Err(Issue::MissingObservation));
    }
    let mut f = base.clone();
    *f.packet(197) = Packet::Food(6);
    *f.packet(200) = Packet::Food(6);
    assert_eq!(f.check(), Err(Issue::MissingObservation));
    let mut f = base.clone();
    *f.packet(199) = hand(&f.reference.operation, 3);
    assert_eq!(f.check(), Err(Issue::MissingObservation));
    let mut f = base.clone();
    *f.packet(198) = Packet::Food(6);
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    let mut f = base.clone();
    *f.packet(201) = hand(&f.reference.operation, 3);
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    for invalid in [Packet::Food(21), Packet::Food(-1)] {
        let mut f = base.clone();
        *f.packet(197) = invalid;
        assert_eq!(f.check(), Err(Issue::Range));
    }
    let invalid = [
        (45, Packet::Food(20)),
        (197, Packet::Food(4)),
        (199, hand(&base.reference.operation, 1)),
        (199, hand(&base.reference.operation, 4)),
        (46, hand(&base.reference.operation, 65)),
        (
            46,
            Packet::Hand {
                slot: 36,
                item_ref: Some("minecraft:apple".into()),
                quantity: 3,
                component_digest: None,
            },
        ),
        (
            199,
            Packet::Hand {
                slot: 36,
                item_ref: Some("minecraft:apple".into()),
                quantity: 0,
                component_digest: None,
            },
        ),
    ];
    for (seq, packet) in invalid {
        let mut f = base.clone();
        *f.packet(seq) = packet;
        assert_eq!(f.check(), Err(Issue::Content));
    }
    for slot in [9, 35, 45] {
        let f = Fixture::new(Example {
            slot,
            ..Example::default()
        });
        assert_eq!(f.check(), Err(Issue::Discontinuity));
    }
    println!("missing carriers, unchanged and reversed food/hand, bounds, three non-hotbar slots");
}

#[test]
fn early_local_frame_has_its_own_registered_identity() {
    let early = |name: &str| {
        let mut f = Fixture::default();
        let frame_id = Some(name.to_owned());
        f.reference.window.opportunities[0]
            .frame_id
            .clone_from(&frame_id);
        mark(&mut f, 2020).event = Event::Read { cut: 201, frame_id };
        f
    };
    let mut f = early("earlier-frame");
    assert_eq!(f.check().unwrap().comparison.nutrition_delta, Some(0.15));
    f.reference.window.opportunities[0].frame_id = None;
    assert_eq!(f.check(), Err(Issue::WindowOrOrder));
    for id in [
        "frame-a",
        "receipt",
        "intent",
        "measurement",
        "input",
        "../hidden",
        "",
    ] {
        assert_eq!(early(id).check(), Err(Issue::Reference));
    }
    let mut f = early("earlier-frame");
    let mut probe = f.reference.window.opportunities[0].clone();
    let mut row = mark(&mut f, 2020).clone();
    row.at.order += 1;
    probe.boundary.at = row.at;
    f.reference.window.opportunities.insert(1, probe);
    let index = f.rows.iter().position(|r| r.at.order == 2030).unwrap();
    f.rows.insert(index, row);
    assert_eq!(f.check(), Err(Issue::Reference));
    let mut f = Fixture::default();
    if let Event::Before { frame_id, .. } = &mut mark(&mut f, 1941).event {
        *frame_id = None;
    }
    assert_eq!(f.check(), Err(Issue::MissingObservation));
    println!("registered earlier frame, absent, mismatched, duplicate or aliased frame IDs");
}

#[test]
fn carrier_can_equal_its_own_sample_upper_for_either_channel() {
    for nutrition in [true, false] {
        let mut f = Fixture::new(Example {
            quantity: 64,
            ..Example::default()
        });
        let key = if nutrition {
            *f.packet(194) = Packet::Food(6);
            *f.packet(197) = Packet::Other;
            *f.packet(200) = Packet::Other;
            *f.packet(201) = Packet::Food(10);
            "food_carrier"
        } else {
            *f.packet(194) = hand(&f.reference.operation, 64);
            *f.packet(199) = Packet::Other;
            *f.packet(201) = hand(&f.reference.operation, 63);
            "hand_carrier"
        };
        f.edit("i")["before"][key] = json!(194);
        f.edit("i")["after"][key] = json!(201);
        f.refresh_blobs();
        assert_eq!(f.check().unwrap().comparison.nutrition_delta, Some(0.15));
    }
    println!("both channels accept carrier = sample upper at P and Q, 64->63");
}
