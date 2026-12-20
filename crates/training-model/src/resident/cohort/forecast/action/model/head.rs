//! Loss and reading use the same pre-clamp f64 inner product. The retained
//! feature and state words are f32 bits, including signed zero.
use super::*;

fn scale(v: u16) -> Result<f32> {
    if v > 1000 {
        return Err("body measurement outside [0,1000]".into());
    }
    Ok(f32::from(v) / 1000.)
}

fn narrow(v: f64) -> Result<u32> {
    let f = v as f32;
    if !v.is_finite() || !f.is_finite() {
        return Err("nonfinite or unrepresentable value".into());
    }
    Ok(f.to_bits())
}

fn expand(bits: u32) -> f64 {
    f64::from(f32::from_bits(bits))
}

#[derive(Default, Copy, Clone)]
pub(super) struct Recent {
    pub(super) current: Body,
    pub(super) age: Option<u8>,
}

impl Recent {
    pub(super) fn observe(&mut self, current: Body) {
        let change = self
            .current
            .into_iter()
            .zip(current)
            .any(|(a, b)| a.zip(b).is_some_and(|(x, y)| x != y));
        self.current = current;
        self.age = if change {
            Some(0)
        } else {
            self.age.map(|n| n + 1).filter(|&n| n < 10)
        };
    }

    fn features(self, transition: &[u32]) -> Result<Vec<u32>> {
        if transition.len() != 2048 || self.age.is_some_and(|a| a >= 10) {
            return Err("transition or elapsed time".into());
        }
        let mut phi = vec![0; WIDTH];
        phi[0] = 1f32.to_bits();
        for (axis, value) in self.current.into_iter().enumerate() {
            if let Some(x) = value {
                phi[1 + 2 * axis] = scale(x)?.to_bits();
                phi[2 + 2 * axis] = 1f32.to_bits();
            }
        }
        phi[5 + usize::from(self.age.unwrap_or(10))] = 1f32.to_bits();
        for (dest, &word) in phi[16..].iter_mut().zip(transition) {
            let t = f32::from_bits(word);
            if !t.is_finite() {
                return Err("nonfinite transition".into());
            }
            *dest = (t / 2048.).to_bits();
        }
        Ok(phi)
    }
}

impl Line {
    fn check(&self) -> Result<()> {
        for array in [&self.w, &self.m, &self.v] {
            if array.len() != WIDTH || array.iter().any(|&v| !expand(v).is_finite()) {
                return Err("bad head shape or value".into());
            }
            if self.k == 0 && array.iter().any(|&v| v != 0) {
                return Err("nonzero initial row".into());
            }
        }
        if self.v.iter().any(|&v| expand(v) < 0.) {
            return Err("negative second moment".into());
        }
        Ok(())
    }

    pub(super) fn change(&self, current: u16, phi: &[u32]) -> Result<Change> {
        if phi.len() != WIDTH || self.w.len() != WIDTH {
            return Err("head feature dimension".into());
        }
        let d = self
            .w
            .iter()
            .zip(phi)
            .fold(0., |sum, (&w, &p)| sum + expand(w) * expand(p));
        let r = f64::from(scale(current)?) + d;
        narrow(d)?;
        narrow(r)?;
        let position = match r {
            v if v < 0. => "below",
            0. => "zero",
            v if v < 1. => "inside",
            1. => "one",
            _ => "above",
        };
        Ok(Change {
            delta: d.to_bits(),
            raw: r.to_bits(),
            position,
            clipped: r.clamp(0., 1.).to_bits(),
        })
    }

    fn step(&mut self, gradient: &[u64]) -> Result<()> {
        if gradient.len() != WIDTH {
            return Err("gradient dimension".into());
        }
        self.k = self.k.checked_add(1).ok_or("head clock overflow")?;
        let bias_m = 1. - 0.9_f64.powf(self.k as f64);
        let bias_v = 1. - 0.999_f64.powf(self.k as f64);
        for (i, &bits) in gradient.iter().enumerate() {
            let q = f64::from_bits(bits);
            let m = 0.9 * expand(self.m[i]) + 0.1 * q;
            let v = 0.999 * expand(self.v[i]) + 0.001 * q * q;
            let step = (m / bias_m) / ((v / bias_v).sqrt() + 1e-8);
            let w = (1. - 0.001 * 0.01) * expand(self.w[i]) - 0.001 * step;
            self.m[i] = narrow(m)?;
            self.v[i] = narrow(v)?;
            self.w[i] = narrow(w)?;
        }
        self.check()
    }
}

impl Head {
    pub(super) fn zero() -> Self {
        Self {
            rows: std::array::from_fn(|_| Line {
                w: vec![0; WIDTH],
                m: vec![0; WIDTH],
                v: vec![0; WIDTH],
                k: 0,
            }),
        }
    }

    pub(super) fn clocks(&self) -> [u64; 4] {
        self.rows.each_ref().map(|line| line.k)
    }

    pub(super) fn check(&self, generation: u64) -> Result<()> {
        for line in &self.rows {
            line.check()?;
        }
        if generation > 1 || self.clocks() != [generation; 4] {
            return Err("wrong head generation or clocks".into());
        }
        if generation == 1 {
            let changed = |pick: fn(&Line) -> &[u32]| {
                self.rows
                    .iter()
                    .flat_map(pick)
                    .any(|&word| expand(word) != 0.)
            };
            if !changed(|r| &r.w) || !changed(|r| &r.m) || !changed(|r| &r.v) {
                return Err("missing head or moment change".into());
            }
        }
        Ok(())
    }

    pub(super) fn first(&self, parent: &Pair, recent: Recent) -> Result<Reading> {
        let [a, b] = &parent.predictions;
        let phi = [
            recent.features(&a.transition)?,
            recent.features(&b.transition)?,
        ];
        self.read(parent, recent, phi)
    }

    // Post-update evaluation retains the full parent read and the feature
    // words taken at issuance. It never consults a branch or future input.
    pub(super) fn again(&self, parent: &Pair, current: Body, first: &Reading) -> Result<Reading> {
        if first.tick != parent.tick {
            return Err("later read at different origin".into());
        }
        self.read(
            parent,
            Recent {
                current,
                age: first.age,
            },
            first.phi.clone(),
        )
    }

    fn read(&self, parent: &Pair, recent: Recent, phi: [Vec<u32>; 2]) -> Result<Reading> {
        forecast::validate(parent, ORDER)?;
        let mut changes = [[None; 2]; 2];
        let mut values = parent.predictions.each_ref().map(|p| p.values.clone());
        for (i, request) in phi.iter().enumerate() {
            for (axis, current) in recent.current.into_iter().enumerate() {
                if let Some(x) = current {
                    let c = self.rows[i * 2 + axis].change(x, request)?;
                    values[i][axis] = narrow(f64::from_bits(c.clipped))?;
                    changes[i][axis] = Some(c);
                }
            }
        }
        Ok(Reading {
            tick: parent.tick,
            age: recent.age,
            phi,
            changes,
            values,
        })
    }

    // Build all four candidates privately. Nothing is committed on error,
    // and the borrowed issuing head survives the update bit for bit.
    pub(super) fn candidate(&self, stats: &Stats) -> Result<Self> {
        let mut rows = self.rows.clone();
        for (i, row) in rows.iter_mut().enumerate() {
            row.check()?;
            if stats.valid[i] > 0 {
                row.step(&stats.q[i])?;
            }
        }
        Ok(Self { rows })
    }
}

// Only these columns of the already authenticated pair may reach the loss.
pub(super) struct Example<'a> {
    pub(super) current: Body,
    pub(super) reading: &'a Reading,
    pub(super) endpoints: [Body; 2],
}

impl Stats {
    pub(super) fn collect<'a>(examples: impl IntoIterator<Item = Example<'a>>) -> Result<Self> {
        let mut valid = [0; 4];
        let mut missing_x = [0; 4];
        let mut missing_y = [0; 4];
        let mut n = 0;
        let mut loss = 0.;
        let mut sums: [Vec<f64>; 4] = std::array::from_fn(|_| vec![0.; WIDTH]);
        for Example {
            current,
            reading,
            endpoints,
        } in examples
        {
            for (i, end) in endpoints.into_iter().enumerate() {
                let phi = &reading.phi[i];
                if phi.len() != WIDTH || phi.iter().any(|&p| !expand(p).is_finite()) {
                    return Err("invalid retained features".into());
                }
                for (axis, value) in end.into_iter().enumerate() {
                    let row = 2 * i + axis;
                    let x = current[axis].map(scale).transpose()?;
                    let y = value.map(scale).transpose()?;
                    let prediction = reading.changes[i][axis];
                    if prediction.is_some() != x.is_some() {
                        return Err("observation and prediction mask differ".into());
                    }
                    missing_x[row] += u64::from(x.is_none());
                    missing_y[row] += u64::from(y.is_none());
                    let (Some(start), Some(stop), Some(d)) = (x, y, prediction) else {
                        continue;
                    };
                    let error = f64::from_bits(d.delta) - (f64::from(stop) - f64::from(start));
                    if !error.is_finite() {
                        return Err("invalid head error".into());
                    }
                    n += 1;
                    valid[row] += 1;
                    loss += if error.abs() <= 1. {
                        0.5 * error * error
                    } else {
                        error.abs() - 0.5
                    };
                    for (g, &p) in sums[row].iter_mut().zip(phi) {
                        *g += error.clamp(-1., 1.) * expand(p);
                    }
                }
            }
        }
        if !loss.is_finite() || sums.iter().flatten().any(|g| !g.is_finite()) {
            return Err("invalid loss or gradient sum".into());
        }
        let mean = (n > 0).then(|| (loss / n as f64).to_bits());
        let q = sums.map(|row| {
            row.into_iter()
                .map(|g| (g / n.max(1) as f64).to_bits())
                .collect()
        });
        Ok(Self {
            valid,
            missing_x,
            missing_y,
            n,
            mean,
            q,
        })
    }
}
