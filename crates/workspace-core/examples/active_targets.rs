//! One synthetic individual, 65 targets, delayed evidence and exact restart.
use emo_workspace_core::target_appraisal::{
    active_targets::{ActiveTargets, Identity},
    *,
};
use serde_json::json;
#[path = "active_targets/scenario.rs"]
mod scenario;
use scenario::*;

fn close(actual: f32, expected: f64) {
    assert!(
        (f64::from(actual) - expected).abs() <= 0.000005,
        "{actual} versus {expected}"
    );
}

fn main() {
    let mut continuous = ActiveTargets::new(identity(), profile()).unwrap();
    let mut timeline = Vec::new();
    let mut restarted: Option<ActiveTargets> = None;
    let mut saved_at = Vec::new();
    let mut assessments = Vec::new();
    for t in 1..=13 {
        let at = stamp(t);
        let inputs = rows(t);
        continuous.advance(at, inputs.clone()).unwrap();
        if let Some(b) = &mut restarted {
            b.advance(at, inputs).unwrap();
            assert_eq!(b.save().unwrap(), continuous.save().unwrap());
        }
        if [2, 11, 12].contains(&t) {
            let (anchor, bytes) = continuous.save().unwrap();
            let verifier = ActiveTargets::restore(&anchor, &bytes).unwrap();
            assert_eq!(verifier.save().unwrap(), (anchor, bytes));
            saved_at.push(at);
            restarted = Some(verifier);
        }
        let state = continuous.state();
        let batch = continuous.journal().last().unwrap();
        let pat = &state.originals["pat"];
        let update = batch.evaluated.get("pat");
        if t >= 3 {
            assert_eq!(state.originals.len(), 65);
            assert_eq!(state.active.len(), 64);
            assert_eq!(state.archived, if t < 12 { ["pat"] } else { ["t63"] });
        }
        if let Some(change) = update {
            assessments.push(json!({"at":at,"change":change,"state":pat}));
        }
        match t {
            1 => {
                assert_eq!(pat.issued["go"].due_ai_ms, 1100);
                assert_eq!((pat.beliefs[0].a, pat.beliefs[0].b), (2., 3.));
                close(pat.audit.impulse[0], 0.75);
            }
            2 => close(pat.audit.impulse[0], 0.15),
            3..=11 => {
                assert_eq!(pat.at, stamp(2));
                assert!(pat.issued["go"].comparison_time.is_none());
            }
            12 => {
                let change = update.unwrap();
                assert!(change.was_archived);
                assert_eq!(change.previous_access, Some(stamp(2)));
                assert_eq!(change.idle_ms, 900);
                assert_eq!(batch.newly_archived, ["t63"]);
                let feedback = &pat.audit.deliveries[0];
                assert!(!feedback.duplicate);
                assert_eq!(feedback.first_at, stamp(12));
                assert_eq!(pat.issued["go"].comparison_time, Some(stamp(11).time));
                let w = batch.weights.previous;
                assert_ne!(w, pat.issued["go"].weights);
                let error = -(w[0] + w[1]) / 2.;
                close(feedback.recent_prediction_error.unwrap(), error);
                close(feedback.self_discrepancy.unwrap(), 0.3375);
                let fast = &pat.projection.fast.values;
                let rho = (-0.05_f64).exp();
                let prior = 0.2 * (0.75 * rho + 0.75 * 0.2);
                close(fast.relevance, prior * (-0.5_f64).exp());
                close(
                    fast.expected_reciprocity,
                    -0.2 * (1. - rho) * (1. + (-0.5_f64).exp()),
                );
                close(fast.self_discrepancy, 0.2 * 0.3375);
                close(fast.recent_prediction_error, 0.2 * error);
            }
            13 => {
                let duplicate = &pat.audit.deliveries[0];
                assert!(duplicate.duplicate);
                assert_eq!(duplicate.first_at, stamp(12));
                assert!(duplicate.feedback.is_none());
                assert_eq!(pat.audit.impulse, [0.; 12]);
                assert_eq!(pat.audit.confidence_impulse, [0.; 12]);
                assert_eq!(pat.beliefs[0].count, 1);
            }
            _ => unreachable!(),
        }
        timeline.push(json!({"at":at, "evaluated":batch.evaluated.keys().collect::<Vec<_>>(),
            "active_count":state.active.len(),"total":state.originals.len(),"archived":state.archived,
            "newly_archived":batch.newly_archived,"weights":batch.weights,"pat_last_access":pat.at}));
    }
    let final_save = continuous.save().unwrap();
    let same_bytes = final_save == restarted.unwrap().save().unwrap();
    assert!(same_bytes);
    let report = json!({
        "format":active_targets::FORMAT, "status":"REFERENCE_ONLY", "qualification":"NOT_QUALIFIED",
        "subjective_experience":"not_determined","identity":identity(),"profile":profile(),
        "axes":value_formation::AXES,"components":COMPONENTS,
        "synthetic":{"timeline":timeline,"pat":assessments,"elapsed_ai_ms":1000,"idle_ai_ms":900,
            "fast_retention":(-0.5_f64).exp(),"resumed_from":saved_at,"same_bytes":same_bytes,
            "final_sha256":hex::encode(final_save.0.sha256)}
    });
    let output = serde_json::to_string(&report).unwrap();
    assert!(output.len() < 2 * 1024 * 1024);
    println!("{output}");
}
