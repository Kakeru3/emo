//! Synthetic public API tests. No actual receipts, actions or external resolver.
#[path = "nutrition_pair/claims.rs"]
mod claims;
#[path = "nutrition_pair/fixture.rs"]
mod fixture;
#[path = "nutrition_pair/originals.rs"]
mod originals;
#[path = "nutrition_pair/sequence.rs"]
mod sequence;

use emo_contracts::nutrition_pair::{Issue, Mask, Reading, compare};
use fixture::{DEFICIT, expected};

#[test]
fn signed_scale_all_441_pairs_and_known_zero() {
    for p in 0..DEFICIT.len() {
        for q in 0..DEFICIT.len() {
            let sample = |n| Reading {
                food: Some(n),
                fatigue: None,
            };
            let delta = compare(sample(p as i32), sample(q as i32))
                .unwrap()
                .nutrition_delta
                .unwrap();
            assert_eq!(delta.to_bits(), expected(p, q).to_bits());
            assert!((-0.6..=0.6).contains(&delta));
        }
    }
    for (p, q, value) in [
        (6, 10, 0.15_f64),
        (10, 14, 0.075),
        (14, 18, 0.009375),
        (10, 6, -0.15),
        (16, 20, 0.0),
        (20, 20, 0.0),
    ] {
        assert_eq!(expected(p, q).to_bits(), value.to_bits());
    }
    println!("441 exact signed results including +0, 6->10 +0.15, 10->14 +0.075");
}

#[test]
fn all_16_masks_and_unpaired_range_errors() {
    for bits in 0..16 {
        let has = |bit| bits & bit != 0;
        let before = Reading {
            food: has(1).then_some(6),
            fatigue: has(4).then_some(0.2),
        };
        let after = Reading {
            food: has(2).then_some(10),
            fatigue: has(8).then_some(0.3),
        };
        let result = compare(before, after).unwrap();
        assert_eq!(
            result.before_known,
            Mask {
                nutrition: has(1),
                fatigue: has(4)
            }
        );
        assert_eq!(
            result.after_known,
            Mask {
                nutrition: has(2),
                fatigue: has(8)
            }
        );
        assert_eq!(
            result.paired,
            Mask {
                nutrition: bits & 3 == 3,
                fatigue: bits & 12 == 12
            }
        );
        assert_eq!(result.nutrition_delta, (bits & 3 == 3).then_some(0.15));
    }
    let absent = Reading {
        food: None,
        fatigue: None,
    };
    let invalid = |x| {
        assert_eq!(compare(x, absent), Err(Issue::Range));
        assert_eq!(compare(absent, x), Err(Issue::Range));
    };
    for n in [-1, 21, i32::MAX, i32::MIN] {
        invalid(Reading {
            food: Some(n),
            ..absent
        });
    }
    for f in [-0.1, 1.01, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        invalid(Reading {
            fatigue: Some(f),
            ..absent
        });
    }
    let zero = Reading {
        food: Some(0),
        fatigue: Some(0.0),
    };
    assert_eq!(compare(zero, zero).unwrap().nutrition_delta, Some(0.0));
    println!("16 masks, 18 range refusals, known zero");
}
