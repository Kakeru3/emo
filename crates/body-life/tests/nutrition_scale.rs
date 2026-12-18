//! Independent C-050 table for the existing, unmodified two-component path.
use body_life::physiology::BodyChange;

const DEFICIT: [i32; 21] = [
    768, 675, 588, 507, 432, 363, 300, 243, 192, 147, 108, 75, 48, 27, 12, 3, 0, 0, 0, 0, 0,
];

fn close(actual: Option<f64>, expected: Option<f64>) {
    match (actual, expected) {
        (Some(a), Some(b)) => assert!((a - b).abs() <= 1e-15, "{a} vs {b}"),
        (None, None) => (),
        _ => panic!("component availability mismatch"),
    }
}

#[test]
fn all_food_pairs_on_reference_scale() {
    let mut maximum_error = 0.0_f64;
    for (p, d0) in DEFICIT.iter().enumerate() {
        for (q, d1) in DEFICIT.iter().enumerate() {
            let value =
                BodyChange::from_pairs(Some(p as f64 / 20.0), Some(q as f64 / 20.0), None, None);
            let expected = f64::from(d0 - d1) / 1280.0;
            close(value.nutrition, Some(expected));
            close(value.total(), Some(expected));
            assert_eq!(value.fatigue, None);
            maximum_error = maximum_error.max((value.nutrition.unwrap() - expected).abs());
        }
    }
    println!("441 nutrition pairs, maximum absolute error {maximum_error:e}");
}

#[test]
fn missing_components_and_independent_total() {
    for bits in 0..16 {
        let change = BodyChange::from_pairs(
            (bits & 1 != 0).then_some(0.3),
            (bits & 2 != 0).then_some(0.5),
            (bits & 4 != 0).then_some(0.2),
            (bits & 8 != 0).then_some(0.3),
        );
        let nutrition = (bits & 3 == 3).then_some(0.15);
        let fatigue = (bits & 12 == 12).then_some(-0.02);
        close(change.nutrition, nutrition);
        close(change.fatigue, fatigue);
        close(
            change.total(),
            match (nutrition, fatigue) {
                (Some(_), Some(_)) => Some(0.13),
                _ => nutrition.or(fatigue),
            },
        );
    }
    println!("16 availability patterns, nutrition +0.15, fatigue -0.02, combined +0.13");
}
