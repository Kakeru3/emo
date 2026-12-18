//! Deterministic reference demonstration. Build commitments in the same
//! Cargo target directory and profile first. See TARGET_APPRAISAL.md.
use emo_workspace_core::target_appraisal::*;
use serde_json::{Value, json};
#[path = "target_appraisal/delivery.rs"]
mod delivery;
#[path = "target_appraisal/synthetic.rs"]
mod synthetic;

fn scope() -> Scope {
    Scope {
        agent_id: "agent".into(),
        branch_id: "main".into(),
        run_id: "run".into(),
        world_id: "home".into(),
        world_epoch: 2,
        world_boot_id: "boot".into(),
        body_ref: "synthetic-body".into(),
        embodiment_epoch: 1,
        target_ref: "pat".into(),
        target_kind: TargetKind::Entity,
    }
}
fn profile() -> SyntheticProfile {
    SyntheticProfile {
        predictor: Predictor {
            model_sha256: persistence::digest(b"synthetic model"),
            input_schema_sha256: persistence::digest(
                b"reference features: distance 0..20, step left/right",
            ),
        },
        axes: value_formation::AXES.map(|axis| Measure {
            method: axis.into(),
            normalization: "synthetic.v1".into(),
            composition: if axis == "body_balance" {
                "nutrition.fatigue".into()
            } else {
                "scalar".into()
            },
        }),
        features: FeatureSpec {
            continuous_id: "distance".into(),
            min: 0.,
            max: 20.,
            category_id: "step".into(),
            categories: vec!["left".into(), "right".into()],
        },
        calibration: Calibration::Uncalibrated,
    }
}
fn input(step: u64, world_ms: u64) -> Cycle {
    Cycle {
        scope: scope(),
        at: Stamp {
            revision: step + 1,
            core_step: step,
            time: Time {
                ai_ms: 100 * step,
                world_ms,
            },
        },
        context: "delivery".into(),
        response_kind: None,
        alternatives: None,
        goals: vec![],
        commitments: vec![],
        observations: vec![],
        recalls: vec![],
    }
}
fn close(actual: f32, expected: f64) {
    assert!(
        (f64::from(actual) - expected).abs() <= 0.000005,
        "{actual} versus {expected}"
    );
}
fn main() {
    let result = json!({
        "format":FORMAT,"status":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED",
        "subjective_experience":"not_determined","scope":scope(),"axes":value_formation::AXES,
        "components":COMPONENTS,"synthetic":synthetic::run(),"delivery":delivery::run()
    });
    let encoded = serde_json::to_string(&result).unwrap();
    assert!(encoded.len() < 2 * 1024 * 1024);
    println!("{encoded}");
}
