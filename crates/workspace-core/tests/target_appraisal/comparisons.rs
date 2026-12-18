use super::*;

fn ready() -> Appraiser {
    let mut a = engine();
    a.advance(issuing(1)).unwrap();
    for t in 2..11 {
        a.advance(blank(t)).unwrap();
    }
    a
}
fn cycle(t: u64, o: Observation) -> Cycle {
    let mut c = blank(t);
    c.observations.push(o);
    c
}
fn detail(s: &State) -> &Match {
    s.audit.deliveries[0].feedback.as_ref().unwrap()
}

#[test]
fn ac5_instant_not_arrival_and_supplemented_zero() {
    let base = ready();
    for measured in [1099, 1100, 1101] {
        let mut a = base.clone();
        a.advance(blank(11)).unwrap();
        let mut o = result(11, 1, 4);
        o.occurred.ai_ms = 1099;
        o.measured.ai_ms = measured;
        o.received = time(12);
        let s = a.advance(cycle(12, o)).unwrap();
        let applied = measured == 1100;
        assert_eq!(
            detail(s).value_status,
            if applied {
                Comparison::Applied
            } else {
                Comparison::WrongInstant
            }
        );
        assert_eq!(detail(s).self_status, detail(s).value_status);
        assert_eq!(s.issued["act.1"].value_event.is_some(), applied);
        assert_eq!(s.issued["act.1"].self_event.is_some(), applied);
        if applied {
            close(s.projection.current.values.self_discrepancy, 0.3375);
            assert_eq!(
                detail(s).observed,
                [true, true, false, false, false, false, false, false]
            );
        }
    }
    let mut a = base;
    let mut o = result(11, 1, 1);
    let b = o.feedback.as_mut().unwrap();
    b.axes[0].as_mut().unwrap().measure.composition = "nutrition".into();
    b.axes[1] = None;
    let s = a.advance(cycle(11, o)).unwrap();
    assert!(
        s.projection
            .current
            .input_missing_mask
            .recent_prediction_error
    );
    assert_eq!(detail(s).value_status, Comparison::NoCommonAxes);
    assert_eq!(
        detail(s).observed,
        [true, false, false, false, false, false, false, false]
    );
    assert_eq!(detail(s).predicted, [true; 8]);
    assert_eq!(detail(s).comparable, [false; 8]);
    assert_eq!(detail(s).self_status, Comparison::Applied);
    let mut a = reopen(&a);
    let mut zero = result(11, 1, 2);
    let b = zero.feedback.as_mut().unwrap();
    b.axes = std::array::from_fn(|i| reading(i, MEANS[i]));
    let s = a.advance(cycle(12, zero)).unwrap();
    assert_eq!(detail(s).self_status, Comparison::AlreadyCompared);
    assert_eq!(detail(s).value_status, Comparison::Applied);
    assert_eq!(s.projection.current.values.recent_prediction_error, 0.);
    assert!(
        !s.projection
            .current
            .input_missing_mask
            .recent_prediction_error
    );
    assert_eq!(s.issued["act.1"].value_event.as_deref(), Some("e2"));
    assert_eq!(s.issued["act.1"].self_event.as_deref(), Some("e1"));
    let s = a.advance(cycle(13, result(11, 1, 3))).unwrap();
    assert_eq!(detail(s).value_status, Comparison::AlreadyCompared);
    assert_eq!(detail(s).self_status, Comparison::AlreadyCompared);
    assert_eq!(s.audit.impulse, [0.; 12]);
    assert!(
        s.projection
            .current
            .input_missing_mask
            .recent_prediction_error
    );
}

#[test]
fn ac5_synthetic_control_required_before_issue_and_positive_feature_weights() {
    for calibration in [
        Calibration::Unknown,
        Calibration::InProgress,
        Calibration::Uncalibrated,
        profile().calibration,
    ] {
        let calibrated = matches!(calibration, Calibration::SyntheticControl { .. });
        let mut a = Appraiser::new(
            scope(),
            SyntheticProfile {
                calibration,
                ..profile()
            },
        )
        .unwrap();
        a.advance(issuing(1)).unwrap();
        for t in 2..11 {
            a.advance(blank(t)).unwrap();
        }
        let mut o = result(11, 1, 1);
        let b = o.feedback.as_mut().unwrap();
        b.category.as_mut().unwrap().confidence = 0.;
        b.continuous.as_mut().unwrap().confidence = 0.;
        let s = a.advance(cycle(11, o)).unwrap();
        assert_eq!(detail(s).value_status, Comparison::Applied);
        assert_eq!(
            detail(s).self_status,
            if calibrated {
                Comparison::NoPositiveWeight
            } else {
                Comparison::Uncalibrated
            }
        );
        assert!(s.issued["act.1"].self_event.is_none());
        let s = a.advance(cycle(12, result(11, 1, 2))).unwrap();
        assert_eq!(s.issued["act.1"].self_event.is_some(), calibrated);
        assert_eq!(detail(s).value_status, Comparison::AlreadyCompared);
        close(
            s.projection.current.values.self_discrepancy,
            if calibrated { 0.3375 } else { 0. },
        );
    }
    for i in 0..3 {
        let mut a = ready();
        let mut o = result(11, 1, 1);
        let b = o.feedback.as_mut().unwrap();
        if i != 0 {
            b.continuous = None;
        }
        if i != 1 {
            b.category = None;
        }
        let s = a.advance(cycle(11, o)).unwrap();
        assert!(s.projection.current.input_missing_mask.self_discrepancy);
        close(
            s.projection.current.values.self_discrepancy,
            [0.2, 0.75, 0.][i],
        );
        assert_eq!(s.issued["act.1"].self_event.is_none(), i == 2);
    }
}
#[test]
fn ac5_provenance_mismatch_unconfirmed_then_confirmed_and_aliases() {
    let mut a = ready();
    for kind in [
        Provenance::Asserted,
        Provenance::Simulated,
        Provenance::Inferred,
        Provenance::Recalled,
    ] {
        let mut o = result(11, 1, 1);
        o.provenance = kind;
        reject(&mut a, cycle(11, o), Error::Provenance);
    }
    for status in [
        Attribution::Unknown,
        Attribution::Unconfirmed,
        Attribution::Censored,
        Attribution::External,
    ] {
        let mut branch = a.clone();
        let mut o = result(11, 1, 1);
        o.feedback.as_mut().unwrap().attribution = status;
        let s = branch.advance(cycle(11, o)).unwrap();
        assert_eq!(detail(s).self_status, Comparison::Unconfirmed);
        assert!(s.issued["act.1"].value_event.is_none());
        assert_eq!(s.audit.impulse, [0.; 12]);
        let s = branch.advance(cycle(12, result(11, 1, 2))).unwrap();
        assert_eq!(detail(s).value_status, Comparison::Applied);
        assert_eq!(detail(s).self_status, Comparison::Applied);
    }
    a.advance(cycle(11, result(11, 1, 1))).unwrap();
    let mut a = reopen(&a);
    for k in 0..4 {
        let mut o = result(11, 1, 2);
        match k {
            0 => o.stream.source_seq = 1,
            1 => o.evidence_ref = "src.1".into(),
            2 => o.feedback.as_mut().unwrap().record_id = "record.1".into(),
            _ => o.feedback.as_mut().unwrap().outcome_id = "out.2".into(),
        }
        reject(&mut a, cycle(12, o), Error::Collision);
    }
    let s = a.advance(cycle(12, result(11, 1, 1))).unwrap();
    assert!(s.audit.deliveries[0].duplicate);
    assert_eq!(s.audit.impulse, [0.; 12]);
}
#[test]
fn ac5_wrong_prediction_metadata_timing_contract_or_feature_is_atomic() {
    let mut a = ready();
    for k in 0..28 {
        let mut o = result(11, 1, 1);
        let b = o.feedback.as_mut().unwrap();
        let p = &mut b.prediction;
        let expected = match k {
            0 => {
                p.action_id = "other".into();
                Error::Forecast
            }
            1 => {
                p.prediction_id = "pred.2".into();
                Error::Forecast
            }
            2 => {
                p.payload_id = "p.b.1".into();
                Error::Forecast
            }
            3 => {
                p.origin.at.revision += 1;
                Error::Forecast
            }
            4 => {
                p.origin.predictor.model_sha256[0] += 1;
                Error::Forecast
            }
            5 => {
                p.origin.predictor.input_schema_sha256[3] += 1;
                Error::Forecast
            }
            6 => {
                p.origin.horizon = Horizon::FiveSeconds;
                Error::Forecast
            }
            7 => {
                p.origin.context = "play".into();
                Error::Forecast
            }
            8 => {
                p.origin.scope.embodiment_epoch += 1;
                Error::Forecast
            }
            9 => {
                p.milestone = "different".into();
                Error::Forecast
            }
            10 => {
                p.candidate_id = "d.1".into();
                Error::Forecast
            }
            11 => {
                b.evidence_event = "other".into();
                Error::Evidence
            }
            12 => {
                b.executed = None;
                Error::Evidence
            }
            13 => {
                b.accepted = Some(time(0));
                Error::Clock
            }
            14 => {
                b.executed = Some(time(0));
                Error::Clock
            }
            15 => {
                b.executed = Some(time(12));
                Error::Clock
            }
            16 => {
                b.axes[0].as_mut().unwrap().measure.normalization = "v3".into();
                Error::Contract
            }
            17 => {
                b.axes[1].as_mut().unwrap().measure.method = "other".into();
                Error::Contract
            }
            18 => {
                b.category.as_mut().unwrap().id = "other".into();
                Error::Contract
            }
            19 => {
                b.continuous.as_mut().unwrap().id = "other".into();
                Error::Contract
            }
            20 => {
                b.category.as_mut().unwrap().value = "neither".into();
                Error::Contract
            }
            21 => {
                b.continuous.as_mut().unwrap().confidence = 1.001;
                Error::Range
            }
            22 => {
                b.axes[0].as_mut().unwrap().value = f32::NAN;
                Error::Range
            }
            23 => {
                b.category.as_mut().unwrap().confidence = f32::INFINITY;
                Error::Range
            }
            24 => {
                o.scope.target_ref = "lee".into();
                Error::Scope
            }
            25 => {
                o.scope.embodiment_epoch += 1;
                Error::Scope
            }
            26 => {
                o.scope.agent_id = "lee".into();
                Error::Scope
            }
            _ => {
                o.scope.world_boot_id = "other".into();
                Error::Scope
            }
        };
        let mut c = cycle(11, o);
        let mut early = body(11, 3);
        early.response = Some(response(&early, Answer::Positive));
        c.observations.insert(0, early);
        c.alternatives = issuing(11).alternatives;
        reject(&mut a, c, expected);
    }
    let s = a.advance(cycle(11, result(11, 1, 1))).unwrap();
    assert_eq!(s.issued.len(), 1);
    assert!(s.beliefs.is_empty());
    println!("28 single-field mutations after staging a new issue and an earlier event");
}

#[test]
fn ac5_reverse_order_across_horizons_only_common_axes() {
    let mut a = engine();
    for t in 1..=302 {
        let mut c = match t {
            1..=3 => issuing(t),
            _ => blank(t),
        };
        if let Some(x) = &mut c.alternatives {
            x.origin.horizon = [
                Horizon::ThirtySeconds,
                Horizon::FiveSeconds,
                Horizon::Second,
            ][t as usize - 1];
            x.issue.as_mut().unwrap().distribution = None;
            x.candidates[1].axes[0] = Axis::Missing(Missing::Input);
        }
        if let Some((i, h)) = match t {
            13 => Some((3, Horizon::Second)),
            52 => Some((2, Horizon::FiveSeconds)),
            302 => Some((1, Horizon::ThirtySeconds)),
            _ => None,
        } {
            let mut o = result(if t == 302 { 301 } else { t }, i, t);
            let b = o.feedback.as_mut().unwrap();
            b.prediction.origin.horizon = h;
            b.axes[1] = reading(1, 1.);
            c.observations.push(o);
        }
        if t == 10 {
            a = reopen(&a);
        }
        let s = a.advance(c).unwrap();
        if !s.audit.deliveries.is_empty() {
            let m = detail(s);
            assert_eq!(m.self_status, Comparison::NoDistribution);
            assert_eq!(
                m.comparable,
                [false, true, false, false, false, false, false, false]
            );
            close(
                s.projection.current.values.recent_prediction_error,
                s.audit.weights.as_ref().unwrap().previous[1] / 4.,
            );
        }
    }
    assert_eq!(a.state().issued.len(), 3);
    for (index, applied) in [(1, "e302"), (2, "e52"), (3, "e13")] {
        assert_eq!(
            a.state().issued[&format!("act.{index}")]
                .value_event
                .as_deref(),
            Some(applied)
        );
    }
}

#[test]
fn ac5_ac6_signed_batch_cancels_before_saturation_and_current_is_last() {
    let mut a = engine();
    for t in 1..=22 {
        let mut c = if t < 13 { issuing(t) } else { blank(t) };
        if let Some(x) = &mut c.alternatives {
            x.candidates[1].axes = axes([if t <= 6 { -1. } else { 1. }; 8]);
        }
        if t == 22 {
            for i in 1..=12 {
                let mut o = result(i + 10, i, i);
                let b = o.feedback.as_mut().unwrap();
                b.axes = std::array::from_fn(|j| reading(j, if i <= 6 { 1. } else { -1. }));
                c.observations.push(o);
            }
            let mut alias = c.clone();
            alias.observations[1].feedback.as_mut().unwrap().outcome_id = "out.1".into();
            reject(&mut a, alias, Error::Collision);
            let mut saturated = a.clone();
            let mut positive = c.clone();
            let mut negative = c.clone();
            negative.observations.drain(..6);
            assert_eq!(
                a.clone()
                    .advance(negative)
                    .unwrap()
                    .projection
                    .fast
                    .values
                    .recent_prediction_error,
                -1.
            );
            positive.observations.truncate(6);
            assert_eq!(
                saturated
                    .advance(positive)
                    .unwrap()
                    .projection
                    .fast
                    .values
                    .recent_prediction_error,
                1.
            );
        }
        a.advance(c).unwrap();
    }
    let s = a.state();
    close(s.audit.impulse[11], 0.);
    close(s.projection.fast.values.recent_prediction_error, 0.);
    close(s.projection.current.values.recent_prediction_error, -1.);
    assert_eq!(s.audit.deliveries.len(), 12);
}

#[test]
fn ac5_supplement_keeps_the_world_instant_owner_and_measurement_confidence() {
    let mut a = ready();
    assert_eq!(a.state().issued["act.1"].provenance, Provenance::Simulated);
    assert!(!a.state().issued["act.1"].direct_external_evidence_credit);
    let mut o = result(11, 1, 1);
    o.feedback.as_mut().unwrap().axes = std::array::from_fn(|_| None);
    o.confidence = 0.75;
    o.importance = 0.5;
    let s = a.advance(cycle(11, o)).unwrap();
    close(
        s.projection.current.confidence.self_discrepancy,
        0.75 * (0.75 + 0.25) / 2.,
    );
    close(s.audit.impulse[7], 0.3375 * 0.75 * 0.5);
    close(
        s.audit.confidence_impulse[7],
        0.75 * 0.5 * (0.75 + 0.25) / 2.,
    );
    let mut x = result(11, 1, 2);
    x.measured.world_ms += 1;
    x.received = time(12);
    reject(&mut a, cycle(12, x), Error::Clock);
    let mut x = result(11, 1, 2);
    x.feedback.as_mut().unwrap().executed = Some(time(4));
    reject(&mut a, cycle(12, x), Error::Collision);
    let mut x = result(11, 1, 2);
    x.confidence = 0.25;
    let previous = a.state().weights;
    let s = a.advance(cycle(12, x)).unwrap();
    let error = -(previous[0] + previous[1]) / 2.;
    close(s.projection.current.values.recent_prediction_error, error);
    close(s.audit.impulse[11], error * 0.25);
    assert_eq!(s.audit.impulse[7], 0.);
}

#[test]
fn ac2_ac4_ac5_true_zeros_are_distinct_from_absence() {
    let mut a = engine();
    let mut issue = issuing(1);
    issue
        .alternatives
        .as_mut()
        .unwrap()
        .issue
        .as_mut()
        .unwrap()
        .distribution = Some(Distribution {
        continuous_mean: 14.,
        probabilities: vec![0., 1.],
    });
    a.advance(issue).unwrap();
    for t in 2..=10 {
        a.advance(blank(t)).unwrap();
    }
    let mut observation = result(11, 1, 1);
    observation.feedback.as_mut().unwrap().axes = std::array::from_fn(|i| reading(i, MEANS[i]));
    let mut c = cycle(11, observation);
    let mut choices = options(11);
    for option in &mut choices.candidates {
        option.axes = std::array::from_fn(|_| Axis::SyntheticControl {
            mean: 0.,
            uncertainty: 0.,
        });
    }
    c.alternatives = Some(choices);
    let mut other = goal(11, 1., None);
    other.target = Some("lee".into());
    c.goals.push(other);
    let s = a.advance(c).unwrap();
    assert_eq!(s.projection.current.values.array(), [0.; 12]);
    let mut mask = [false; 12];
    mask[5] = true;
    assert_eq!(s.projection.current.input_missing_mask.array(), mask);
    assert_eq!(s.audit.deliveries[0].self_discrepancy, Some(0.));
    assert_eq!(s.audit.deliveries[0].recent_prediction_error, Some(0.));
    assert_eq!(s.projection.current.confidence.self_discrepancy, 0.5);
    assert_eq!(s.projection.current.confidence.uncertainty, 1.);
    let mut empty = blank(12);
    empty.response_kind = None;
    let s = a.advance(empty).unwrap();
    assert_eq!(s.projection.current.values.uncertainty, 1.);
    assert_eq!(s.projection.current.confidence.uncertainty, 0.);
    assert!(s.projection.current.input_missing_mask.expected_reciprocity);
    assert!(s.projection.current.input_missing_mask.self_discrepancy);
}
