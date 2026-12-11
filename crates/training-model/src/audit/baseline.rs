use emo_training_data::{Kind, Row, Spec, Split, Stream};
use emo_training_model::{action_index, training::targets};
use serde::{Deserialize, Serialize};

// Welford covariance is accumulated only for matched, observed train pairs.
#[derive(Default, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Fit {
    pub labels: u64,
    mean_y: f64,
    pairs: u64,
    mean_pair_y: f64,
    mean_x: f64,
    xx: f64,
    xy: f64,
}
impl Fit {
    pub fn add(&mut self, x: Option<f64>, y: f64) {
        self.labels += 1;
        self.mean_y += (y - self.mean_y) / self.labels as f64;
        if let Some(x) = x {
            self.pairs += 1;
            let dx = x - self.mean_x;
            self.mean_x += dx / self.pairs as f64;
            self.mean_pair_y += (y - self.mean_pair_y) / self.pairs as f64;
            self.xx += dx * (x - self.mean_x);
            self.xy += dx * (y - self.mean_pair_y);
        }
    }
    pub fn predict(&self, x: Option<f64>) -> Option<f64> {
        if self.labels == 0 {
            return None;
        }
        Some(match x {
            Some(x) if self.xx > 0. => self.mean_pair_y + (self.xy / self.xx) * (x - self.mean_x),
            _ => self.mean_y,
        })
    }
}
pub fn current(row: &Row, j: usize) -> Option<f64> {
    [
        row.input.nutrition,
        row.input.fatigue,
        row.input.project_progress,
    ]
    .get(j)
    .copied()
    .flatten()
    .map(|v| f64::from(v) / 1000.)
}
pub type Fits = [[Fit; 30]; 6];
pub fn fit_train_only() -> Result<Fits, String> {
    let spec = Spec::standard(Kind::Long, 7, 713);
    assert_eq!(spec.split(), Split::Train);
    let mut fits = [[Fit::default(); 30]; 6];
    for row in Stream::new(spec)? {
        let a = action_index(row.input.action);
        for (j, observed) in targets(&row).into_iter().enumerate() {
            if let Some(y) = observed {
                fits[a][j].add(current(&row, j % 6), f64::from(y));
            }
        }
    }
    Ok(fits)
}
