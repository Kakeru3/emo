//! Recompute from raw values, including both separate stores. These
//! constants describe item 1007 in the pinned pumpkin-data, not outcomes.
use eyre::{Result, ensure, eyre};

const APPLE: i64 = 1007;

fn saturation(bits: i64) -> Result<f32> {
    let f = f32::from_bits(bits.try_into()?);
    ensure!((0.0..=20.).contains(&f), "invalid saturation");
    Ok(f)
}

pub(super) fn eat(v: &[i64]) -> Result<[i32; 2]> {
    ensure!(
        v.len() == 16
            && (0..20).contains(&v[0])
            && v[2] == 4
            && v[3] == i64::from(2.4_f32.to_bits()),
        "eat arguments"
    );
    let level = (v[0] + v[2]).min(20);
    let sat = (saturation(v[1])? + saturation(v[3])?).clamp(0., level as f32);
    ensure!(
        v[4] == level && v[5] == i64::from(sat.to_bits()),
        "eat calculation"
    );
    // Repeated reads are not a substitute for the original loads. This
    // comparison also requires a disjoint interval, checked separately.
    ensure!(
        v[14..16] == v[0..2]
            && v[6..8] == v[0..2]
            && v[8..10] == [v[4], v[1]]
            && v[10..12] == v[4..6]
            && v[12..14] == v[4..6],
        "eat stores"
    );
    Ok([v[0] as i32, v[12] as i32])
}

pub(super) fn effect(v: &[i64], amp: i64) -> Result<[i32; 2]> {
    ensure!(
        v.len() == 5 && matches!(amp, 0 | 3) && v[0] == amp && (0..20).contains(&v[1]),
        "saturation arguments"
    );
    let level = (v[1] + v[0] + 1).min(20);
    let sat = (saturation(v[2])? + ((v[0] + 1) * 2) as f32).min(level as f32);
    ensure!(
        v[3] == level && v[4] == i64::from(sat.to_bits()),
        "saturation stores"
    );
    Ok([v[1] as i32, v[3] as i32])
}

pub(super) fn hand(v: &[i64], selected: u8, uid: i32, count: i32, clear: bool) -> Result<[i32; 2]> {
    ensure!(v.len() == if clear { 10 } else { 22 }, "slot shape");
    ensure!(
        selected < 9 && v[0] == i64::from(selected) && v[1] == v[0],
        "slot selection"
    );
    ensure!(uid != 0 && (1..=64).contains(&count), "active stack");
    let before = &v[v.len() - 8..v.len() - 4];
    let after = &v[v.len() - 4..];
    ensure!(
        before == [APPLE, 0, i64::from(count), i64::from(uid)]
            && after == [before[0], before[1], before[2] - 1, before[3]],
        "locked slot stores"
    );
    if !clear {
        ensure!(
            &v[2..6] == before && &v[6..10] == after && &v[10..14] == after,
            "remainder or setter argument"
        );
    }
    Ok([before[2] as i32, after[2] as i32])
}

pub(super) fn intervals(from: u64, to: u64, start: u64, end: u64) -> Result<bool> {
    if from > to || start > end {
        return Err(eyre!("reversed interval"));
    }
    Ok(from <= end && start <= to)
}
