//! resident-body-delta v1。通常系列を1周期ずつ進め、次の要求に条件づけて
//! 本人が1秒後に観測する栄養と疲労を予測する。学習は明示した Train の対だけ。
//! 資格は NOT_QUALIFIED。実生活での更新・経験信用を与えない。

mod fit;
mod life;
mod parent;
mod save;
#[cfg(test)]
mod tests;

pub use fit::{Counts, Update};
pub use life::{Example, Issued, Life, Trace, check_spec};
pub use parent::Parent;
pub use save::SavedHead;

use emo_training_data::{Action, Observation, Spec};

type Result<T> = std::result::Result<T, String>;
type Body = [Option<u16>; 2];
const REQUESTS: [Action; 2] = [Action::Eat, Action::Rest];
const HORIZON: usize = 10;
const WIDTH: usize = 2064;
const HIDDEN: usize = 2048;
type Features = Box<[f32; WIDTH]>;

impl Parent {
    pub(super) fn frozen_model(&self) -> &crate::Model {
        &self.model
    }
}

impl Prediction {
    pub(super) fn features(&self) -> &[f32; WIDTH] {
        &self.features
    }
}

fn body(input: &Observation) -> Body {
    [input.nutrition, input.fatigue]
}

fn fraction(value: u16) -> Result<f32> {
    if value > 1000 {
        return Err("身体観測が 0〜1000 の範囲外".into());
    }
    Ok(f32::from(value) / 1000.)
}

fn checked(value: f64) -> Result<f32> {
    let reduced = value as f32;
    if !value.is_finite() || !reduced.is_finite() {
        return Err("非有限値または f32 の範囲外".into());
    }
    Ok(reduced)
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Recent {
    current: Body,
    age: Option<usize>,
}

impl Recent {
    fn observe(&mut self, current: Body) {
        let changed = self
            .current
            .into_iter()
            .zip(current)
            .any(|(a, b)| a.zip(b).is_some_and(|(x, y)| x != y));
        self.current = current;
        self.age = if changed {
            Some(0)
        } else {
            self.age.map(|t| t + 1).filter(|&t| t < HORIZON)
        };
    }

    // 起点・出所・時計・分岐の識別子は特徴に渡さない。
    fn features(&self, transition: &[f32; HIDDEN]) -> Result<Features> {
        let mut phi = Box::new([0.; WIDTH]);
        phi[0] = 1.;
        for (axis, value) in self.current.into_iter().enumerate() {
            if let Some(x) = value {
                phi[1 + axis * 2] = fraction(x)?;
                phi[2 + axis * 2] = 1.;
            }
        }
        phi[5 + self.age.unwrap_or(HORIZON)] = 1.;
        for (p, &t) in phi[16..].iter_mut().zip(transition) {
            if !t.is_finite() {
                return Err("行為別遷移に非有限値".into());
            }
            *p = t / HIDDEN as f32;
        }
        Ok(phi)
    }
}

/// f32 に丸める前の生値の位置。飽和とちょうど端を区別する。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Below,
    Zero,
    Inside,
    One,
    Above,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub delta: f32,
    pub raw: f32,
    pub position: Position,
    // Huber の計算まで、発行時の内積の精度を保つ。
    exact_delta: f64,
}

/// 要求と軸の順序は全て Eat, Rest と栄養, 疲労。添字 2〜29 は親のまま。
#[derive(Debug, PartialEq)]
pub struct Prediction {
    pub request: Action,
    pub parent: [f32; 30],
    pub values: [f32; 30],
    pub change: [Option<Change>; 2],
    features: Features,
}

/// 発行前の同一起点を共有する2予測。出所と数値列をまとめて記録する。
#[derive(Debug, PartialEq)]
pub struct Forecast {
    pub spec: Spec,
    pub tick: u64,
    pub sim_ms: u64,
    pub source_sha256: String,
    pub forward_sha256: String,
    pub parent_sha256: String,
    pub head_sha256: String,
    pub observed_action: Action,
    pub current: Body,
    pub change_age: Option<usize>,
    pub predictions: [Prediction; 2],
}

#[derive(Clone)]
struct Row {
    w: Features,
    m: Features,
    v: Features,
    k: u64,
}

impl Row {
    fn zero() -> Self {
        Self {
            w: Box::new([0.; WIDTH]),
            m: Box::new([0.; WIDTH]),
            v: Box::new([0.; WIDTH]),
            k: 0,
        }
    }

    fn change(&self, x: u16, phi: &[f32; WIDTH]) -> Result<Change> {
        let d = self
            .w
            .iter()
            .zip(phi)
            .fold(0., |sum, (&w, &p)| sum + f64::from(w) * f64::from(p));
        let delta = checked(d)?;
        let r = f64::from(fraction(x)?) + d;
        let raw = checked(r)?;
        let position = match r {
            v if v < 0. => Position::Below,
            0. => Position::Zero,
            v if v < 1. => Position::Inside,
            1. => Position::One,
            _ => Position::Above,
        };
        Ok(Change {
            delta,
            raw,
            position,
            exact_delta: d,
        })
    }
}

/// 4行の係数と行ごとの AdamW の状態。親は保持せず実重みの SHA に束縛する。
pub struct Head {
    parent_sha256: String,
    rows: [Row; 4],
}

impl Head {
    pub fn new(parent: &Parent) -> Self {
        Self::zero(parent.weights_sha256())
    }

    fn zero(parent_sha256: &str) -> Self {
        Self {
            parent_sha256: parent_sha256.into(),
            rows: std::array::from_fn(|_| Row::zero()),
        }
    }

    fn predict(
        &self,
        index: usize,
        recent: Recent,
        transition: &[f32; HIDDEN],
        parent: [f32; 30],
    ) -> Result<Prediction> {
        if parent.iter().any(|n| !n.is_finite()) {
            return Err("親出力に非有限値".into());
        }
        let features = recent.features(transition)?;
        let mut values = parent;
        let mut change = [None; 2];
        for (axis, observed) in recent.current.into_iter().enumerate() {
            if let Some(x) = observed {
                let result = self.rows[2 * index + axis].change(x, &features)?;
                values[axis] = match result.position {
                    Position::Below => 0.,
                    Position::Above => 1.,
                    _ => result.raw,
                };
                change[axis] = Some(result);
            }
        }
        Ok(Prediction {
            request: REQUESTS[index],
            parent,
            values,
            change,
            features,
        })
    }
}
