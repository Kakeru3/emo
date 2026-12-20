use super::*;

// 検査側は 8 隅を列挙し、一つずつ耳からの距離を測る。
fn corners(origin: [i32; 3], ear80: [i32; 3]) -> i64 {
    (0..8)
        .map(|mask| {
            let mut squared = 0;
            for (i, (a, e)) in origin.into_iter().zip(ear80).enumerate() {
                let upper = mask & (1 << i) != 0;
                let corner = a + if upper { 4 } else { 0 };
                squared += i64::from(corner * 80 - e).pow(2);
            }
            squared
        })
        .max()
        .unwrap()
}

#[test]
fn closed_farthest_corner_at_twelve_and_adjacent_ear_units() {
    let a = [8, 68, 8];
    for (x, expected, heard) in [
        (321, 920_321, true),
        (320, 921_600, true),
        (319, 922_881, false),
    ] {
        let ear = [x, 5440, 320];
        assert_eq!(corners(a, ear), expected);
        assert_eq!(audible(a, ear), heard);
    }
    assert!(!audible([i32::MIN; 3], [i32::MAX; 3]));
    assert!(!audible([i32::MAX; 3], [i32::MIN; 3]));
}

#[test]
fn ear_membership_is_half_open_on_each_axis() {
    let a = [-4, 64, 0];
    for axis in 0..3 {
        let mut ear = [-320, 5120, 0];
        assert!(contains(a, ear));
        ear[axis] -= 1;
        assert!(!contains(a, ear));
        ear[axis] += 320;
        assert!(contains(a, ear));
        ear[axis] += 1;
        assert!(!contains(a, ear));
    }
    for p in [[4., 64., 0.], [7.875, 67.875, 3.875]] {
        assert_eq!(
            project(&bell(p, 0).unwrap()).unwrap(),
            Some(Location::Unknown)
        );
    }
}

#[test]
fn independent_distances_floor_cells_and_negative_edges() {
    for (a, distance2) in [
        ([4, 64, 8], 654_464),
        ([8, 64, 8], 884_864),
        ([12, 64, 8], 1_320_064),
        ([-4, 64, 4], 808_064),
    ] {
        let ear = [440, 5248, 200];
        assert_eq!(corners(a, ear), distance2);
        assert_eq!(audible(a, ear), distance2 <= 921_600);
    }
    for (x, estimate) in [
        (-33, None),
        (-32, Some(-1.9375)),
        (-1, Some(-1.9375)),
        (0, Some(2.0625)),
        (31, Some(2.0625)),
        (32, Some(6.0625)),
    ] {
        let sound = bell([f64::from(x) / 8.0, 65.5, 5.5], 0).unwrap();
        assert_eq!(
            project(&sound).unwrap(),
            estimate.map(|q| Location::Estimated([q, 66.0625, 6.0625]))
        );
    }
}

fn error_squared_256(p: [f64; 3]) -> f64 {
    let sound = bell(p, 0).unwrap();
    let Some(Location::Estimated(q)) = project(&sound).unwrap() else {
        panic!("expected an estimate")
    };
    assert_eq!(q, [6.0625, 66.0625, 10.0625]);
    let mut squared = 0.;
    for (input, estimated) in p.into_iter().zip(q) {
        assert_ne!((estimated * 8.).fract(), 0.);
        squared += ((input - estimated) * 16.).powi(2);
    }
    squared
}

#[test]
fn sample_errors_and_extreme_grid_points_share_the_same_estimate() {
    for (p, expected) in [
        ([5.5, 65.5, 9.5], 243.),
        ([4.375, 65.5, 9.375], 931.),
        ([6.625, 64.125, 10.75], 1163.),
    ] {
        assert_eq!(error_squared_256(p), expected);
    }
    let mut worst = 0.0_f64;
    for x in [4., 7.875] {
        for y in [64., 67.875] {
            for z in [8., 11.875] {
                worst = worst.max(error_squared_256([x, y, z]));
            }
        }
    }
    assert_eq!(worst, 3267.);
    assert!(worst < 4.0_f64.powi(2) * 256.);
    for x in [12., 15.875] {
        assert_eq!(project(&bell([x, 65.5, 9.5], 0).unwrap()).unwrap(), None);
    }
}
