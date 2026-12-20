use super::*;
use crate::{SavedForward, values};
use cycle_encoder::Content;
use protocol::{ROWS, spec};

fn plan() -> Registration {
    Registration::current(Series::A, "unit-a").unwrap()
}

#[test]
fn only_short_81_is_admitted_before_generation_including_all_split_derivatives() {
    let valid = plan();
    let mut opens = 0;
    let mut reject = |candidate: &Registration| {
        let result = candidate.admit(|_| {
            opens += 1;
            Ok(())
        });
        assert!(result.is_err());
    };
    for (kind, end) in [(Kind::Short, 1000), (Kind::Long, 40)] {
        for history in 0..=end {
            let s = Spec::standard(kind, history, 713);
            if s == spec() {
                continue;
            }
            let mut candidate = valid.clone();
            candidate.spec = s;
            candidate.family = s.family();
            candidate.split = s.split();
            reject(&candidate);
            candidate.split = Split::Train;
            reject(&candidate);
        }
    }
    for s in [
        Spec { ticks: 0, ..spec() },
        Spec {
            ticks: 1199,
            ..spec()
        },
        Spec {
            ticks: 1201,
            ..spec()
        },
        Spec {
            dataset_seed: 714,
            ..spec()
        },
        Spec {
            history: u32::MAX,
            ..spec()
        },
    ] {
        reject(&Registration {
            spec: s,
            ..valid.clone()
        });
    }
    let mut value = serde_json::to_value(&valid).unwrap();
    for (key, bad) in [
        ("live", "true"),
        ("evaluation", "true"),
        ("research", "true"),
        ("purpose", r#""study""#),
        ("windows", "3"),
        ("window_rows", "199"),
        ("family", "9"),
        ("start_tick", "1"),
        ("experience_credit", "1"),
        ("format", r#""v0""#),
        ("qualification", r#""QUALIFIED""#),
    ] {
        let old = value[key].take();
        value[key] = serde_json::from_str(bad).unwrap();
        reject(&serde_json::from_value(value.clone()).unwrap());
        value[key] = old;
    }
    assert_eq!(opens, 0);
    valid
        .admit(|s| {
            assert_eq!(s, spec());
            opens += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(opens, 1);
    assert!(Registration::current(Series::A, "").is_err());
    assert!(Registration::current(Series::A, "../run").is_err());
    assert!(Registration::current(Series::A, &"a".repeat(65)).is_err());
    println!("0 unauthorized openings; only standard Short 81 Train seed 713 ticks 1200");
}

#[test]
fn profile_and_canonical_envelopes_require_exact_keys_types_and_receipts() {
    let p = plan();
    let profile: serde_json::Value = serde_json::from_str(&p.profile_text).unwrap();
    assert_eq!(profile["id"], "emo.c040.parent-training.v1");
    assert_eq!(profile["input"]["history"], 81);
    assert_eq!(
        profile["output"]["horizons_ticks"],
        serde_json::json!([10, 50, 300, 6000, 36000])
    );
    assert_eq!(profile["authority"]["evaluation"], false);
    assert_eq!(
        profile["model"]["group_widths"],
        serde_json::json!([512, 1024, 512])
    );
    assert_eq!(p.binding.profile, sha(p.profile_text.as_bytes()));
    assert_eq!(p.binding.source_table, sha(&envelope(&p.sources).unwrap()));
    let raw = String::from_utf8(envelope(&p).unwrap()).unwrap();
    assert_eq!(decode::<Registration>(raw.as_bytes()).unwrap(), p);
    for bad in [
        format!("{raw}\n"),
        raw.replacen(r#""live":false,"#, "", 1),
        raw.replacen(r#""live":false"#, r#""live":false,"live":true"#, 1),
        raw.replacen(r#""live":false"#, r#""live":0"#, 1),
        raw.replacen(r#""live":false"#, r#""live":false,"extra":false"#, 1),
    ] {
        assert_ne!(bad, raw);
        assert!(decode::<Registration>(bad.as_bytes()).is_err());
    }
    let hash = sha(b"registration");
    for bad in [
        String::new(),
        hash.to_uppercase(),
        hash[7..].to_string(),
        format!("{hash}0"),
    ] {
        let invalid = Receipts {
            registration: bad,
            windows: vec![],
            seal: None,
        };
        assert!(invalid.validate().is_err());
    }
    let mut receipts = Receipts {
        registration: hash.clone(),
        windows: vec![hash.clone()],
        seal: Some(hash.clone()),
    };
    assert!(receipts.validate().is_err());
    receipts.windows.push(hash.clone());
    receipts.validate().unwrap();
    receipts.windows.push(hash);
    assert!(receipts.validate().is_err());
}

#[test]
fn receipt_event_and_action_mask_match_absence_and_future_is_excluded() {
    let d = &Device::flex();
    let projection = LinearConfig::new(32, 128).init(d);
    let (row, verified) = plan()
        .admit(CycleStream::new)
        .unwrap()
        .take(ROWS)
        .map(Result::unwrap)
        .find(|(row, _)| row.input.receipt.is_some() && row.input.nutrition.is_some())
        .unwrap();
    let now = row.sim_ms;
    let encode = |mode| {
        values(
            Encoder::encode_with(&projection, &verified, mode, d)
                .unwrap()
                .vector(),
        )
    };
    let full = encode(Mode::Full);
    let masked = encode(Mode::MaskCurrentReceipt);
    assert_ne!(full, masked);
    assert_eq!(full[509], 1.);
    assert_eq!(&masked[508..510], &[0., 0.]);
    // Independently assemble the entire vector from the same authorized
    // observation with the receipt event and action field physically removed.
    let mut absent = vec![];
    for slot in &verified.snapshot().slots {
        match &slot.content {
            Content::Events(events) => {
                let mut events = events.clone();
                let before = events.len();
                events.retain(|e| e.kind != "task_receipt" || e.time_ms != now);
                assert_eq!(events.len() + 1, before);
                let block = Encoder::project_events(&projection, &events, now, Mode::Full, d)
                    .unwrap()
                    .unwrap();
                absent.extend(values(block));
            }
            Content::Action(a) => {
                let mut a = *a;
                a[14] = None;
                absent.extend(Content::Action(a).local(now).unwrap());
            }
            other => absent.extend(other.local(now).unwrap()),
        }
    }
    assert_eq!(absent.len(), 512);
    assert_eq!(absent, masked);
    let mut future = row.clone();
    future.future[0].observed = None;
    assert_ne!(training::targets(&row), training::targets(&future));
    assert_eq!(row.input, future.input);
    assert_eq!(masked, encode(Mode::MaskCurrentReceipt));
    let mut body = [None; 16];
    body[0] = Some(0.);
    assert_eq!(
        &Content::Body(body).local(now).unwrap()[..4],
        &[0., 1., 0., 0.]
    );
    learning::check_row(&row, &verified, row.tick).unwrap();
    let mut wrong = row.clone();
    wrong.sim_ms += 1;
    assert!(learning::check_row(&wrong, &verified, row.tick).is_err());
    assert!(learning::check_row(&future, &verified, row.tick).is_err());
}

#[test]
fn awaiting_unobserved_negative_terminal_and_ten_tick_latent_support() {
    let (mut row, _) = plan()
        .admit(CycleStream::new)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let mut teacher = row.future[0].observed.take().unwrap();
    row.future.iter_mut().for_each(|f| f.observed = None);
    assert_eq!(training::targets(&row), [None; 30]);
    teacher.nutrition = Some(0);
    teacher.fatigue = None;
    teacher.promise = Some(emo_training_data::Promise::Awaiting);
    teacher.partner_observed_response = None;
    row.future[0].observed = Some(teacher.clone());
    let y = training::targets(&row);
    assert_eq!([y[0], y[1], y[4], y[5]], [Some(0.), None, None, None]);
    teacher.promise = Some(emo_training_data::Promise::Missed);
    teacher.partner_observed_response = Some(false);
    row.future[0].observed = Some(teacher);
    assert_eq!(&training::targets(&row)[4..6], &[Some(0.), Some(0.)]);
    row.input.nutrition = Some(0);
    for start in [0, 200] {
        let mut counts = [0; 6];
        for i in 0..11 {
            row.tick = start + i + 1;
            learning::observe(&mut counts, &row, i as usize);
            assert_eq!(counts[5], if i == 10 { 2048 } else { 0 });
        }
    }
}

#[test]
fn all_missing_does_not_apply_adamw_even_with_bounded_readout() {
    let d = &Device::flex().autodiff();
    let m = Model::new(Profile::Smoke, d);
    let hash = checkpoint::weight_hash(&m);
    let mut opt = AdamWConfig::new().init();
    let mut forward = Forward::new(Profile::Smoke, d);
    let rows = plan()
        .admit(CycleStream::new)
        .unwrap()
        .take(20)
        .map(|item| {
            let (mut row, _) = item?;
            row.input.nutrition = None;
            row.input.fatigue = None;
            row.input.project_progress = None;
            row.input.receipt = None;
            for f in &mut row.future {
                f.observed = None;
            }
            Ok((row, None))
        });
    let (after, u) =
        training::train_with_readout(m, &mut opt, &mut forward, rows, 0, d, bounded::readout)
            .unwrap();
    assert_eq!(u.counts, [0; 6]);
    assert!(!u.optimizer_step && u.loss.is_none());
    assert!(opt.to_record().is_empty());
    assert_eq!(hash, checkpoint::weight_hash(&after));
}

#[test]
fn replay_checks_exact_canonical_cursor_and_unused_slow_state() {
    let p = plan();
    let mut source = p.admit(CycleStream::new).unwrap();
    for _ in 0..ROWS {
        source.next().unwrap().unwrap();
    }
    let bytes = source.snapshot().unwrap();
    let mut good = p.admit(CycleStream::new).unwrap();
    let counts = learning::replay(&mut good, 0, &bytes).unwrap();
    assert!(counts[5] > 0 && counts[5] <= 190 * 2048);
    assert_eq!(good.snapshot().unwrap(), bytes);
    let mut bad = p.admit(CycleStream::new).unwrap();
    assert!(learning::replay(&mut bad, 0, b"not a snapshot").is_err());
    let d = &Device::flex();
    let mut saved: SavedForward = Forward::new(Profile::Full, d).save();
    saved.h[2][0] = 0.1;
    assert!(learning::restore_forward(&json(&saved).unwrap(), 0, d).is_err());
    saved.h[2][0] = 0.;
    saved.h[1][0] = f32::INFINITY;
    assert!(learning::restore_forward(&json(&saved).unwrap(), 0, d).is_err());
}

#[test]
fn bounded_read_and_failed_or_competing_publication_leave_prior_bytes_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let prior = root.path().join("prior");
    fs::write(&prior, b"keep").unwrap();
    assert!(archive::bounded_read(&prior, 3).is_err());
    assert_eq!(archive::bounded_read(&prior, 4).unwrap(), b"keep");
    let link = root.path().join("alias");
    std::os::unix::fs::symlink(&prior, &link).unwrap();
    assert!(archive::bounded_read(&link, 4).is_err());
    fs::remove_file(&link).unwrap();
    let new = root.path().join("new");
    let failure: Result<()> = checkpoint::publish(&new, |p| {
        fs::write(p.join("partial"), b"x").unwrap();
        Err("explicit pre-publication failure".into())
    });
    assert!(failure.unwrap_err().contains("explicit"));
    assert!(!new.exists());
    fs::create_dir(&new).unwrap();
    assert!(checkpoint::publish(&new, |_| Ok(())).is_err());
    assert_eq!(fs::read_dir(new).unwrap().count(), 0);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    assert_eq!(fs::read(prior).unwrap(), b"keep");
}
