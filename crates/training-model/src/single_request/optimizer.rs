//! Each condition inherits the two parameter identities of the frozen transition.
//! Validate the stored bytes before Burn can infer IDs/ranks or drop a missing state.
use super::*;
use burn::{optim::OptimizerRecord, store::ModuleRecord};
use burn_pack::{Bytes, DType, Reader, Scalar};
use std::collections::BTreeMap;

type Parameters = [(&'static str, u64, Vec<usize>); 2];
type Hashes = BTreeMap<String, String>;

fn parameters(transition: &Linear) -> Result<Parameters> {
    let weight = &transition.weight;
    let bias = transition.bias.as_ref().ok_or("transition bias missing")?;
    if weight.id == bias.id {
        return Err("transition has duplicate parameter IDs".into());
    }
    Ok([
        ("weight", weight.id.val(), weight.val().dims().to_vec()),
        ("bias", bias.id.val(), bias.val().dims().to_vec()),
    ])
}

fn verify(owners: &Parameters, bytes: Bytes, adam_step: Option<usize>) -> Result<Hashes> {
    proof::metadata(&bytes)?;
    let reader = Reader::from_bytes(bytes).map_err(err)?;
    let mut paths = reader.metadata().clone();
    let mut scalars = reader.scalars().clone();
    let mut tensors = BTreeMap::new();
    for t in reader.into_tensors().map_err(err)? {
        if tensors.insert(t.name.clone(), t).is_some() {
            return Err("duplicate transition or AdamW tensor".into());
        }
    }
    let mut hashes = Hashes::new();
    for (path, id, dims) in owners {
        let mut check = |name: String, second_moment: bool| -> Result<()> {
            let t = tensors
                .remove(&name)
                .ok_or_else(|| format!("missing {name}"))?;
            if t.dtype != DType::F32 || t.param_id != Some(*id) || t.shape.to_vec() != *dims {
                return Err(format!("wrong dtype, parameter ID or shape for {name}"));
            }
            let data = t.into_bytes().map_err(err)?;
            if data.len() != 4 * dims.iter().product::<usize>()
                || data.as_chunks::<4>().0.iter().any(|value| {
                    let x = f32::from_le_bytes(*value);
                    !x.is_finite() || (second_moment && x < 0.)
                })
            {
                return Err(format!("invalid numerical data for {name}"));
            }
            let key = match name.split_once('.') {
                Some((_, field)) => format!("{path}.{field}"),
                None => name,
            };
            hashes.insert(key, cycle_encoder::sha(&data));
            Ok(())
        };
        if let Some(step) = adam_step {
            if paths.remove(&id.to_string()).as_deref() != Some(*path) {
                return Err(format!("AdamW path or ID mismatch for {path}"));
            }
            for (suffix, expected) in [("__rank", dims.len()), ("momentum.time", step)] {
                if scalars.remove(&format!("{id}.{suffix}")) != Some(Scalar::UInt(expected as u64))
                {
                    return Err(format!("AdamW {suffix} mismatch for {path}"));
                }
            }
            check(format!("{id}.momentum.moment_1"), false)?;
            check(format!("{id}.momentum.moment_2"), true)?;
        } else {
            check(path.to_string(), false)?;
        }
    }
    if !paths.is_empty() || !scalars.is_empty() || !tensors.is_empty() {
        return Err("unexpected transition or AdamW key".into());
    }
    Ok(hashes)
}

fn encode(arm: &Arm) -> Result<[Bytes; 2]> {
    Ok([
        arm.transition
            .clone()
            .into_record()
            .into_bytes()
            .map_err(err)?,
        arm.opt.into_bytes().map_err(err)?,
    ])
}

fn verified(owners: &Parameters, pair: &[Bytes; 2], step: usize) -> Result<String> {
    let weights = verify(owners, pair[0].clone(), None)?;
    let moments = verify(owners, pair[1].clone(), Some(step))?;
    let shapes = owners.each_ref().map(|(path, _, dims)| (path, dims));
    Ok(cycle_encoder::digest(&(shapes, step, weights, moments)))
}

pub(super) fn save(
    parent: &Model,
    dir: &Path,
    arms: &[Arm; 2],
    step: usize,
) -> Result<([String; 4], [String; 2])> {
    let owners = parameters(&parent.transition)?;
    let mut payloads = [const { String::new() }; 4];
    let mut state = [const { String::new() }; 2];
    for (i, arm) in arms.iter().enumerate() {
        let bytes = encode(arm)?.map(Bytes::shared);
        state[i] = verified(&owners, &bytes, step)?;
        for (k, data) in bytes.into_iter().enumerate() {
            let index = 2 * i + k;
            let path = dir.join(PAYLOADS[index]);
            payloads[index] = cycle_encoder::sha(&data);
            fs::write(&path, &data[..]).map_err(err)?;
            if payloads[index] != file_hash(&path)? {
                return Err("transition or AdamW changed during publication".into());
            }
        }
    }
    Ok((payloads, state))
}

pub(super) fn fresh(parent: &Model) -> [Arm; 2] {
    std::array::from_fn(|_| Arm {
        transition: parent.transition.clone().unfreeze().train(),
        opt: AdamWConfig::new().init(),
    })
}

pub(super) fn load(parent: &Model, dir: &Path, chunk: &Chunk) -> Result<[Arm; 2]> {
    let owners = parameters(&parent.transition)?;
    let read = |i: usize| -> Result<Bytes> {
        let bytes = fs::read(dir.join(PAYLOADS[i])).map_err(err)?;
        if cycle_encoder::sha(&bytes) != chunk.payloads[i] {
            return Err(format!("changed checkpoint payload {}", PAYLOADS[i]));
        }
        Ok(Bytes::from_bytes_vec(bytes).shared())
    };
    let mut arms = fresh(parent);
    for (i, arm) in arms.iter_mut().enumerate() {
        let bytes = [read(2 * i)?, read(2 * i + 1)?];
        let original = verified(&owners, &bytes, chunk.completed)?;
        if original != chunk.transition_adamw_sha256[i] {
            return Err(format!(
                "unexpected transition or AdamW state for {}",
                PAYLOADS[2 * i]
            ));
        }
        let [model, adam] = bytes;
        arm.transition = arm
            .transition
            .clone()
            .try_load_record(ModuleRecord::from_bytes(model).map_err(err)?)
            .map_err(err)?;
        arm.opt = AdamWConfig::new()
            .init()
            .load_record(OptimizerRecord::from_bytes(adam).map_err(err)?);
        if original != verified(&owners, &encode(arm)?, chunk.completed)?
            || chunk.weights[i] != weight_hash(&model_for(parent, arm))
            || chunk.weights[i] == WEIGHTS
        {
            return Err("transition or AdamW differs after load".into());
        }
    }
    Ok(arms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use burn_pack::{Tensor as Packed, Writer};

    fn owners() -> Parameters {
        [("weight", 17, vec![2, 1]), ("bias", 23, vec![1])]
    }

    fn tensor(name: String, id: u64, shape: &[usize], value: f32) -> Packed {
        let bytes = value.to_le_bytes().repeat(shape.iter().product());
        Packed::new(
            name,
            DType::F32,
            shape.to_vec(),
            Some(id),
            Bytes::from_bytes_vec(bytes),
        )
    }

    fn adam_tensors() -> Vec<Packed> {
        let mut tensors = Vec::new();
        for (_, id, dims) in owners() {
            for k in 1..=2 {
                tensors.push(tensor(format!("{id}.momentum.moment_{k}"), id, &dims, 0.25));
            }
        }
        tensors
    }

    fn metadata(tensors: Vec<Packed>) -> Writer {
        let mut writer = Writer::new(tensors);
        for (path, id, dims) in owners() {
            writer = writer
                .with_metadata(&id.to_string(), path)
                .with_scalar(&format!("{id}.__rank"), Scalar::UInt(dims.len() as u64))
                .with_scalar(&format!("{id}.momentum.time"), Scalar::UInt(2));
        }
        writer
    }

    #[test]
    fn stored_transition_has_exact_parent_ownership_and_finite_f32_values() {
        let bytes = |weight_id: u64, value: f32| {
            Writer::new(vec![
                tensor("weight".into(), weight_id, &[2, 1], value),
                tensor("bias".into(), 23, &[1], 0.5),
            ])
            .into_bytes()
            .unwrap()
        };
        assert_eq!(verify(&owners(), bytes(17, 0.25), None).unwrap().len(), 2);
        assert!(verify(&owners(), bytes(23, 0.25), None).is_err());
        assert!(verify(&owners(), bytes(17, f32::INFINITY), None).is_err());
    }

    #[test]
    fn four_moments_need_the_right_owner_clock_shape_and_values() {
        let check = |writer: Writer| verify(&owners(), writer.into_bytes().unwrap(), Some(2));
        let expected = check(metadata(adam_tensors())).unwrap();
        assert_eq!(expected.len(), 4);
        let mut reversed = adam_tensors();
        reversed.reverse();
        assert_eq!(check(metadata(reversed)).unwrap(), expected);

        let mut foreign = owners();
        foreign[0].1 = 3;
        let bytes = metadata(adam_tensors()).into_bytes().unwrap();
        assert!(verify(&foreign, bytes.clone(), Some(2)).is_err());
        assert!(verify(&owners(), bytes, Some(1)).is_err());

        for bad in [
            metadata(adam_tensors()).with_metadata("17", "bias"),
            metadata(adam_tensors()).with_metadata("31", "other"),
            metadata(adam_tensors()).with_scalar("23.__rank", Scalar::UInt(2)),
            metadata(adam_tensors()).with_scalar("17.momentum.time", Scalar::UInt(1)),
            metadata(adam_tensors()).with_scalar("17.another", Scalar::UInt(1)),
        ] {
            assert!(check(bad).is_err());
        }
        let mut missing = adam_tensors();
        missing.pop();
        assert!(check(metadata(missing)).is_err());
        let mut extra = adam_tensors();
        extra.push(tensor("extra".into(), 17, &[1], 1.));
        assert!(check(metadata(extra)).is_err());

        for replacement in [
            tensor("17.momentum.moment_2".into(), 23, &[2, 1], 0.25),
            tensor("17.momentum.moment_2".into(), 17, &[1, 2], 0.25),
            tensor("17.momentum.moment_2".into(), 17, &[2, 1], -0.25),
            tensor("17.momentum.moment_2".into(), 17, &[2, 1], f32::NAN),
        ] {
            let mut tensors = adam_tensors();
            tensors[1] = replacement;
            assert!(check(metadata(tensors)).is_err());
        }
        let mut wrong_type = adam_tensors();
        wrong_type[0].dtype = DType::I32;
        assert!(check(metadata(wrong_type)).is_err());
    }
}
