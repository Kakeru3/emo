//! Resolve Burn optimizer parameter IDs to model paths before comparing any moments.
use super::*;
use burn_pack::{DType, Reader, Tensor as Packed};
use std::collections::BTreeMap;

pub(super) struct Pack {
    pub tensors: BTreeMap<String, Packed>,
    pub scalars: BTreeMap<String, u64>,
}

fn named(key: &str, ids: &BTreeMap<String, String>) -> Result<String, String> {
    let (id, field) = key.split_once('.').ok_or("missing optimizer path")?;
    let path = ids
        .get(id)
        .ok_or_else(|| format!("unmapped optimizer parameter {id}"))?;
    Ok(format!("{path}.{field}"))
}
impl Pack {
    pub fn read(path: &Path, optimizer: bool) -> Result<Self, String> {
        let reader = Reader::from_file_exact(path).map_err(err)?;
        let ids = reader.metadata().clone();
        let mut scalars = BTreeMap::new();
        for (k, v) in reader.scalars() {
            let name = if optimizer {
                named(k, &ids)?
            } else {
                k.clone()
            };
            if scalars
                .insert(name, u64::try_from(*v).map_err(err)?)
                .is_some()
            {
                return Err("duplicate scalar path".into());
            }
        }
        let mut tensors = BTreeMap::new();
        for t in reader.into_tensors().map_err(err)? {
            let name = if optimizer {
                let id = t
                    .name
                    .split_once('.')
                    .and_then(|(id, _)| id.parse::<u64>().ok());
                if id.is_none() || id != t.param_id {
                    return Err("AdamW tensor named ID differs from stored parameter ID".into());
                }
                named(&t.name, &ids)?
            } else {
                t.name.clone()
            };
            if t.dtype != DType::F32 || tensors.insert(name, t).is_some() {
                return Err("invalid f32 tensor path or dtype".into());
            }
        }
        Ok(Self { tensors, scalars })
    }

    pub fn moment_summary(&self, time: u64) -> Result<Value, String> {
        if self.tensors.len() != 44 || self.scalars.len() != 44 {
            return Err("expected 22 pairs of AdamW moments and 44 scalars".into());
        }
        let mut params = BTreeMap::new();
        for (name, one) in &self.tensors {
            let Some(path) = name.strip_suffix(".momentum.moment_1") else {
                continue;
            };
            let two = self
                .tensors
                .get(&format!("{path}.momentum.moment_2"))
                .ok_or("missing second moment")?;
            if one.shape != two.shape
                || self.scalars.get(&format!("{path}.__rank")) != Some(&(one.shape.rank() as u64))
                || self.scalars.get(&format!("{path}.momentum.time")) != Some(&time)
            {
                return Err(format!("wrong AdamW rank, step time or shape at {path}"));
            }
            let first = one.to_bytes().map_err(err)?;
            let second = two.to_bytes().map_err(err)?;
            for data in [&first, &second] {
                if data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|v| !f32::from_le_bytes(*v).is_finite())
                {
                    return Err(format!("nonfinite saved AdamW moment at {path}"));
                }
            }
            params.insert(path,json!({"shape":one.shape.to_vec(),"dtype":"f32","time":time,"moment_1":cycle_encoder::sha(&first),"moment_2":cycle_encoder::sha(&second)}));
        }
        if params.len() != 22 {
            return Err("missing named AdamW parameter".into());
        }
        Ok(json!(params))
    }
    pub fn match_model(&self, model: &Pack) -> Result<(), String> {
        for (key, t) in &self.tensors {
            let (name, _) = key
                .rsplit_once(".momentum.")
                .ok_or("unexpected optimizer field")?;
            let weight = model
                .tensors
                .get(name)
                .ok_or_else(|| format!("optimizer parameter absent from model: {name}"))?;
            if t.shape != weight.shape || t.param_id.is_none() || t.param_id != weight.param_id {
                return Err(format!("moment shape differs from model at {name}"));
            }
        }
        Ok(())
    }
    pub fn compare(&self, right: &Self) -> Result<Value, String> {
        if self.tensors.keys().ne(right.tensors.keys()) {
            return Err("different tensor path sets".into());
        }
        let mut delta = Drift::default();
        let mut paths = BTreeMap::new();
        for (name, a) in &self.tensors {
            let b = &right.tensors[name];
            if a.shape != b.shape {
                return Err(format!("tensor shape changed at {name}"));
            }
            let x = a.to_bytes().map_err(err)?;
            let y = b.to_bytes().map_err(err)?;
            let mut field = Drift::default();
            field.add(
                name,
                x.as_chunks::<4>().0.iter().map(|v| f32::from_le_bytes(*v)),
                y.as_chunks::<4>().0.iter().map(|v| f32::from_le_bytes(*v)),
            )?;
            delta.merge(&field);
            paths.insert(name, field.report());
        }
        let mut v = delta.report();
        v["paths"] = json!(paths);
        v["scalar_fields_equal"] = json!(self.scalars == right.scalars);
        v["exact"] = json!(delta.exact() && self.scalars == right.scalars);
        Ok(v)
    }
}
#[derive(Default)]
pub(super) struct Drift {
    n: u64,
    bits_different: u64,
    nonfinite: u64,
    max: f64,
    sum_squares: f64,
    first: Option<(String, usize)>,
}
impl Drift {
    pub fn add(
        &mut self,
        name: &str,
        x: impl ExactSizeIterator<Item = f32>,
        y: impl ExactSizeIterator<Item = f32>,
    ) -> Result<(), String> {
        if x.len() != y.len() {
            return Err(format!("number of values differs for {name}"));
        }
        for (i, (a, b)) in x.zip(y).enumerate() {
            self.n += 1;
            if a.to_bits() != b.to_bits() {
                self.bits_different += 1;
                if self.first.is_none() {
                    self.first = Some((name.to_owned(), i));
                }
            }
            if !a.is_finite() || !b.is_finite() {
                self.nonfinite += 1;
            } else {
                let diff = f64::from(a) - f64::from(b);
                self.max = self.max.max(diff.abs());
                self.sum_squares += diff * diff;
            }
        }
        Ok(())
    }
    fn merge(&mut self, field: &Self) {
        self.n += field.n;
        self.bits_different += field.bits_different;
        self.nonfinite += field.nonfinite;
        self.max = self.max.max(field.max);
        self.sum_squares += field.sum_squares;
        if self.first.is_none() {
            self.first.clone_from(&field.first);
        }
    }
    pub fn exact(&self) -> bool {
        self.bits_different == 0 && self.nonfinite == 0
    }
    pub fn report(&self) -> Value {
        json!({"exact":self.exact(),"n":self.n,"different_bits":self.bits_different,"nonfinite":self.nonfinite,"first_difference":self.first,"max_abs":self.max,"rms":(self.sum_squares/self.n.max(1) as f64).sqrt()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn difference_preserves_signed_zero_and_reports_numerical_errors() {
        let mut d = Drift::default();
        d.add("slow", [0.0, 1.0].into_iter(), [-0.0, 4.0].into_iter())
            .unwrap();
        let v = d.report();
        assert_eq!(v["different_bits"], 2);
        assert_eq!(v["max_abs"], 3.0);
        assert_eq!(v["first_difference"], json!(["slow", 0]));
        assert_eq!(v["exact"], false);
        assert!((v["rms"].as_f64().unwrap() - (4.5_f64).sqrt()).abs() < 1e-12);
    }

    #[test]
    fn moment_tensor_names_must_refer_to_an_actual_parameter() {
        let ids = BTreeMap::from([("31".into(), "cells.0.bias".into())]);
        assert_eq!(
            named("31.momentum.time", &ids).unwrap(),
            "cells.0.bias.momentum.time"
        );
        assert!(named("32.momentum.time", &ids).is_err());
    }
}
