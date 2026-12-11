use burn::tensor::Device;
use cycle_encoder::{
    model::{Encoder, Mode, attention},
    source, *,
};
use serde_json::Value;
fn event(id: u64) -> Event {
    Event {
        id: format!("event-{id:02}"),
        source: "observed-source".into(),
        kind: "new_event_type".into(),
        target: None,
        resource_delta: None,
        confidence: None,
        time_ms: id,
        origin: Origin::Asserted,
        relevance: None,
        urgent: id == 39,
    }
}
#[test]
fn event_admission_survives_overflow_retry_and_conflict() {
    let mut queue = EventQueue::default();
    let events: Vec<_> = (0..40).rev().map(event).collect();
    let first = queue.advance(events.clone(), 40).unwrap();
    assert_eq!(first.len(), 32);
    assert_eq!(first[0].id, "event-39");
    assert_eq!(first[31].id, "event-30");
    let checkpoint = serde_json::to_vec(&queue).unwrap();
    let mut restored: EventQueue = serde_json::from_slice(&checkpoint).unwrap();
    assert!(restored.advance(vec![], 40).is_err());
    assert!(restored.advance(vec![], 39).is_err());
    let mut conflict = event(39);
    conflict.origin = Origin::Predicted;
    assert!(restored.advance(vec![event(40), conflict], 41).is_err());
    assert_eq!(serde_json::to_vec(&restored).unwrap(), checkpoint);
    assert_eq!(
        restored.advance(events, 41).unwrap(),
        (31..39).map(event).collect::<Vec<_>>()
    );
    assert!(restored.pending().is_empty());
}
#[test]
fn event_fields_missing_zero_unknown_time_clipping_and_origin() {
    let mut e = event(10);
    let x = e.token(10).unwrap();
    assert_eq!(x[0], 1.);
    assert_eq!(x[17], 0.);
    assert_eq!(x[19], 0.);
    assert_eq!(x[23], 1.);
    assert_eq!(x[25], 1.);
    assert_eq!(x[31], 0.);
    e.resource_delta = Some(-2.);
    e.relevance = Some(0.);
    e.target = Some(Target::Person);
    let x = e.token(9_000_000).unwrap();
    assert_eq!(&x[18..20], &[-1., 1.]);
    assert_eq!(&x[30..32], &[0., 1.]);
    assert_eq!(x[22], 1.);
    assert_eq!(x[13], 1.);
    assert!(e.token(9).is_err());
    e.confidence = Some(f32::INFINITY);
    assert!(e.token(10).is_err());
}
#[test]
fn schema_and_runtime_layout_agree() {
    let p: Value = serde_json::from_slice(PROFILE).unwrap();
    assert_eq!(p["event_vocabulary"], serde_json::json!(VOCAB));
    let mut offset = 0;
    for (i, (_, start, len)) in BLOCKS.iter().enumerate() {
        assert_eq!(*start, offset);
        assert_eq!(p["blocks"][i]["start"], offset);
        assert_eq!(p["blocks"][i]["width"], *len);
        offset += len;
    }
    assert_eq!(offset, 512);
    let mut values = [None; 16];
    values[0] = Some(0.);
    values[15] = Some(7_200_000.);
    let body = Content::Body(values).local(0).unwrap();
    assert_eq!(&body[..4], &[0., 1., 0., 0.]);
    assert_eq!(&body[30..], &[1., 1.]);
    values[1] = Some(f32::NEG_INFINITY);
    assert!(Content::Body(values).local(0).is_err());
    let mut rows = [[None; 4]; 8];
    rows[7][3] = Some(-2.);
    assert_eq!(&Content::Goals(rows).local(0).unwrap()[62..], &[-1., 1.]);
    let mut a = [None; 16];
    a[11] = Some(-0.25);
    assert_eq!(&Content::Action(a).local(0).unwrap()[22..24], &[-0.25, 1.]);
}
#[test]
fn archived_and_synthetic_evidence_have_separate_times_and_routes() {
    let historical = source::workspace().unwrap();
    let s = historical.snapshot();
    assert_eq!(s.sim_ms, 60000);
    let Content::Recall(memories) = &s.slots[1].content else {
        panic!("recall slot")
    };
    assert_eq!(memories[0].time_ms, Some(30000));
    assert_eq!(memories[0].signed_delta, Some(-0.001));
    let d = Device::flex();
    let m = Encoder::new(&d);
    let prediction = m.inspect(&historical, Mode::Full, &d).unwrap();
    assert_eq!(
        prediction
            .reads
            .iter()
            .map(|r| (r.pass, r.slot_id))
            .collect::<Vec<_>>(),
        [(2, 0), (2, 2)]
    );
    let att = attention(&historical);
    assert_eq!(att.reads.len(), 1);
    assert_eq!(att.reads[0].source_ref, prediction.reads[0].source_ref);
    assert_ne!(
        att.reads[0].authorized_input,
        prediction.reads[0].authorized_input
    );
    let mut forged = s.clone();
    forged.slots[1].attention_use = Some("forged".into());
    assert!(verify(&forged).is_err());
    let synthetic = source::at(8, 120).unwrap();
    let snapshot = synthetic.snapshot();
    let Content::Recall(mems) = &snapshot.slots[3].content else {
        panic!("recall slot")
    };
    assert!(mems.iter().all(|m| m.time_ms.unwrap() < snapshot.sim_ms));
    assert_eq!(mems.len(), 8);
    let pure = m.inspect(&synthetic, Mode::Full, &d).unwrap();
    for (mode, j) in [(Mode::WithoutEvents, 0), (Mode::WithoutRecall, 3)] {
        let cut = m.inspect(&synthetic, mode, &d).unwrap();
        assert!(cut.reads.iter().all(|r| r.role != BLOCKS[j].0));
        for i in 0..5 {
            assert_eq!(cut.block_digests[i] == pure.block_digests[i], i != j);
        }
    }
    assert_eq!(
        m.encode(&synthetic, Mode::Full, &d)
            .unwrap()
            .vector()
            .dims(),
        [1, 512]
    );
    let first = source::at(8, 1).unwrap();
    let Content::Action(a) = &first.snapshot().slots[4].content else {
        panic!("action")
    };
    assert_eq!(a[11], None);
    let Content::Action(a) = &snapshot.slots[4].content else {
        panic!("action")
    };
    assert!(a[11].is_some());
}
