//! Administration only. One fresh, offline App per stimulus. Neither the
//! scoring inputs nor this report are part of the resident's Bundle.
use super::{Bundle, Capture, capture, policy_digest, sound};
use crate::hud::hash;
use eyre::{Result, ensure, eyre};
use serde_json::{Value, json};
use std::collections::BTreeMap;

mod contracts;
mod expected;
mod fixture;

const POLICY: &str = "sha256:1a1b15f8515d2c278f84708a5be0f08d572db6a358691dbb24e8432313e1163f";
type Samples = BTreeMap<&'static str, Capture>;

fn hashes(bundle: &Bundle) -> Vec<String> {
    bundle
        .sounds
        .iter()
        .chain([&bundle.frame])
        .map(|bytes| format!("sha256:{}", hash(bytes)))
        .collect()
}

fn boundary() -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for (dx, squared, admit) in [(1, 920321, true), (0, 921600, true), (-1, 922881, false)] {
        let ear = [320 + dx, 5440, 320];
        let d2 = expected::farthest([8, 68, 8], ear);
        let yes = sound::audible([8, 68, 8], ear);
        ensure!((d2, yes) == (squared, admit), "boundary");
        rows.push(json!({"distance_squared_x6400":d2,"admitted":yes}));
    }
    Ok(rows)
}

#[derive(Default)]
struct Measurements {
    sent: usize,
    sounds: usize,
    unknown: usize,
    errors: Vec<i32>,
    within: usize,
    windows: Vec<Value>,
}

impl Measurements {
    fn observe(
        &mut self,
        bundle: &Bundle,
        rings: &[fixture::Ring],
        gold: bool,
    ) -> Result<Vec<u64>> {
        let mut times = Vec::new();
        for ring in rings {
            let Some(mut reference) = expected::observation(ring, times.len() + 1) else {
                continue;
            };
            reference.sort_all_objects();
            let bytes = bundle
                .sounds
                .get(times.len())
                .ok_or_else(|| eyre!("missing sound"))?;
            ensure!(*bytes == serde_json::to_vec(&reference)?, "sound bytes");
            let record: Value = serde_json::from_slice(bytes)?;
            times.push(
                record["clock"]["game_tick"]
                    .as_u64()
                    .ok_or_else(|| eyre!("clock"))?,
            );
            let location = &record["payload"]["perceived_location"];
            match location["location_quality"].as_str() {
                Some("unknown") => self.unknown += 1,
                Some("estimated") => {
                    // The checked values are all small, exact multiples of 1/16.
                    let mut d2 = 0;
                    for (axis, r) in ["x", "y", "z"].into_iter().zip(ring.grid) {
                        let q = location["position"][axis]
                            .as_f64()
                            .ok_or_else(|| eyre!("position"))?;
                        d2 += ((16. * q) as i32 - 2 * r).pow(2);
                    }
                    ensure!(d2 > 0 && d2 <= 16 * 16 * 4 * 4, "error radius");
                    self.within += 1;
                    self.errors.push(d2);
                }
                _ => eyre::bail!("quality"),
            }
        }
        ensure!(bundle.sounds.len() == times.len(), "extra sound");
        let mut frame = expected::frame(gold, times.len());
        frame.sort_all_objects();
        ensure!(bundle.frame == serde_json::to_vec(&frame)?, "frame bytes");
        self.sounds += bundle.sounds.len();
        Ok(times)
    }

    fn take(&mut self, w: fixture::Window) -> Result<Capture> {
        let count = w.batches.iter().map(Vec::len).sum::<usize>();
        let sample = capture(w.batches)?;
        let bundle = sample.published();
        sample.verify(bundle)?;
        ensure!(sample.received() == count && sample.sent() == 0, "receipts");
        let times = self.observe(bundle, w.rings, w.gold)?;
        self.sent += sample.sent();
        self.windows.push(
            json!({"case":w.name,"receipts":sample.received(),"sound_ticks":times,
            "record_hashes":hashes(bundle)}),
        );
        Ok(sample)
    }
}

fn compare(samples: &Samples) -> Result<Vec<[&'static str; 2]>> {
    let bundle = |key: &str| samples[key].published();
    let mut equal = Vec::new();
    for [a, b] in [
        ["S0", "S1"],
        ["S0", "S2"],
        ["S0", "S3"],
        ["E0", "E1"],
        ["E0", "E2"],
        ["E0", "E3"],
        ["E0", "Q1"],
        ["E0", "Q2"],
        ["S0", "F"],
    ] {
        ensure!(
            bundle(a) == bundle(b) && hashes(bundle(a)) == hashes(bundle(b)),
            "noninterference"
        );
        equal.push([a, b]);
    }
    // Full byte comparisons against the independent model already require
    // the exact material/position differences and T/J order and clocks.
    let baseline = bundle("E0");
    ensure!(
        baseline.frame != bundle("S0").frame && bundle("V").frame != bundle("S0").frame,
        "visible difference"
    );
    ensure!(
        baseline.sounds != bundle("D").sounds && baseline.frame == bundle("D").frame,
        "audible difference"
    );
    ensure!(
        bundle("T").sounds.first() == baseline.sounds.first()
            && bundle("J").sounds.first() == bundle("U").sounds.first()
            && bundle("J").sounds != bundle("T").sounds,
        "order"
    );
    Ok(equal)
}

fn measure() -> Result<(Samples, Value)> {
    ensure!(policy_digest() == POLICY, "policy");
    let windows = fixture::controls()?;
    fixture::alternatives(&windows)?;
    let mut samples = Samples::new();
    let mut m = Measurements::default();
    for w in windows {
        ensure!(samples.insert(w.name, m.take(w)?).is_none(), "duplicate");
    }
    let equal = compare(&samples)?;
    ensure!(
        (
            samples.len(),
            m.sounds,
            m.errors.len(),
            m.unknown,
            m.within,
            equal.len(),
            m.sent
        ) == (16, 12, 10, 2, 10, 9, 0),
        "totals"
    );
    ensure!(
        m.errors == [243, 243, 243, 243, 931, 1163, 787, 243, 243, 243],
        "squared errors"
    );
    let report = json!({
        "mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","C01":"NOT_RUN",
        "perception_policy_digest":policy_digest(),"windows":m.windows,"frames":samples.len(),
        "sounds":m.sounds,"estimated":m.errors.len(),"unknown":m.unknown,"sent":m.sent,
        "equal_pairs":equal,"matched":equal.len(),"within_radius":m.within,
        "error_squared_x256":m.errors,"boundary":boundary()?,
    });
    Ok((samples, report))
}

/// Fixed, trusted Linux launcher only. The supervisor independently verifies
/// the pinned executable and its hash. No untrusted input or live endpoints.
pub fn verify() -> Result<Value> {
    let validator = contracts::Validator::open()?;
    let (samples, mut report) = measure()?;
    report["contracts"] = validator.validate(&samples)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_eight_corners_fix_the_expected_range() {
        for (origin, distance) in [
            ([4, 64, 8], 654464),
            ([8, 64, 8], 884864),
            ([12, 64, 8], 1320064),
            ([-4, 64, 4], 808064),
        ] {
            assert_eq!(expected::farthest(origin, [440, 5248, 200]), distance);
        }
    }

    #[test]
    fn all_sixteen_windows_match_independent_rays_records_and_thresholds() -> Result<()> {
        let (_, data) = measure()?;
        assert_eq!(data["matched"], 9);
        assert_eq!(data["windows"][14]["sound_ticks"], json!([100, 102]));
        assert_eq!(data["windows"][15]["sound_ticks"], json!([100, 100]));
        Ok(())
    }
}
