//! All substitutions start with genuine records and renew the affected payload
//! digest. The same release CLI must reject the optimizer itself.
use super::*;
use burn_pack::{Bytes, DType, Reader, Scalar, Tensor, Writer};

const FOREIGN: &str = "AdamW id/path mismatch at cells.0.new_gate.hidden_transform.bias";
const FUTURE: &str =
    "AdamW momentum.time mismatch at cells.0.new_gate.hidden_transform.bias, expected 1";
const LAG: &str =
    "AdamW momentum.time mismatch at cells.2.new_gate.hidden_transform.bias, expected 2";
const WEIGHT: &str = "cells.0.new_gate.hidden_transform.weight";

struct Swap {
    label: &'static str,
    bad: PathBuf,
    copy: PathBuf,
    end: usize,
    reason: &'static str,
}

fn swap(src: &Path, dest: PathBuf, end: usize, donor: &Path, from: usize) -> PathBuf {
    let bad = prefix(src, dest, end, false);
    substitute(
        &chunk(&bad, end),
        "adam.bpk",
        1,
        &chunk(donor, from).join("adam.bpk"),
    );
    bad
}

// Mutate one active path in a real full-size pack. Return the expected error
// for that field, or None for internally valid representations.
fn edit(original: Bytes, case: &str) -> (Bytes, Option<String>) {
    let reader = Reader::from_bytes(original).unwrap();
    let mut paths = reader.metadata().clone();
    let mut scalars = reader.scalars().clone();
    let mut tensors = reader.into_tensors().unwrap();
    let id = paths
        .iter()
        .find(|(_, path)| *path == WEIGHT)
        .unwrap()
        .0
        .clone();
    let i = tensors
        .iter()
        .position(|t| t.name == format!("{id}.momentum.moment_2"))
        .unwrap();
    let reason = match case {
        "wrong-name" | "missing-pair" => {
            if case == "wrong-name" {
                tensors[i].name.push('5');
            } else {
                tensors.remove(i);
            }
            Some(format!("AdamW pair missing at {WEIGHT}"))
        }
        "foreign-id" | "missing-id" | "shape" | "dtype" => {
            let t = &mut tensors[i];
            match case {
                "foreign-id" => t.param_id = Some(t.param_id.unwrap() ^ 1),
                "missing-id" => t.param_id = None,
                "shape" => t.shape = [1, t.shape.iter().product()].into(),
                _ => t.dtype = DType::I32,
            }
            Some(format!("AdamW dtype/id/shape mismatch at {WEIGHT}"))
        }
        "extra-key" => {
            scalars.insert(format!("{id}.extra"), Scalar::UInt(1));
            Some("AdamW unexpected key/cardinality".into())
        }
        "inactive-path" => {
            paths.insert(id, "encoder.weight".into());
            Some(format!("AdamW id/path mismatch at {WEIGHT}"))
        }
        "rank" | "missing-rank" => {
            let key = format!("{id}.__rank");
            if case == "rank" {
                scalars.insert(key, Scalar::UInt(1));
            } else {
                scalars.remove(&key);
            }
            Some(format!("AdamW __rank mismatch at {WEIGHT}, expected 2"))
        }
        "one-time" => {
            scalars.insert(format!("{id}.momentum.time"), Scalar::UInt(2));
            Some(format!(
                "AdamW momentum.time mismatch at {WEIGHT}, expected 1"
            ))
        }
        "nonfinite" | "negative-second" | "finite-bit" => {
            let (name, dtype, shape, param, bytes) = tensors.remove(i).into_parts().unwrap();
            let mut values = bytes.to_vec();
            match case {
                "nonfinite" => values[..4].copy_from_slice(&f32::NAN.to_le_bytes()),
                "negative-second" => values[..4].copy_from_slice(&(-1.0f32).to_le_bytes()),
                _ => values[0] ^= 1,
            }
            tensors.push(Tensor::new(
                name,
                dtype,
                shape,
                param,
                Bytes::from_bytes_vec(values),
            ));
            (case != "finite-bit").then(|| format!("AdamW invalid numerical data at {WEIGHT}"))
        }
        "reordered" => {
            tensors.reverse();
            None
        }
        _ => unreachable!(),
    };
    let mut writer = Writer::new(tensors);
    for (k, v) in paths {
        writer = writer.with_metadata(&k, &v);
    }
    for (k, v) in scalars {
        writer = writer.with_scalar(&k, v);
    }
    (writer.into_bytes().unwrap(), reason)
}

pub(super) struct Controls {
    swaps: Vec<Swap>,
    archived: PathBuf,
    equivalent: PathBuf,
    paired: PathBuf,
    edits: Vec<(&'static str, PathBuf, Option<String>)>,
}

impl Controls {
    pub(super) fn prepare(inputs: &Path, v1: &Path, v2: &Path, v3: &Path) -> Self {
        let root = inputs.join("adam");
        fs::create_dir(&root).unwrap();
        let mut swaps = Vec::new();
        for (label, end, donor, from, reason) in [
            ("foreign", 1, v1, 1, FOREIGN),
            ("future", 1, v3, 2, FUTURE),
            ("lag", 74, v3, 73, LAG),
        ] {
            let bad = swap(v3, root.join(label), end, donor, from);
            let copy = prefix(&bad, root.join(format!("{label}-copy")), end, true);
            swaps.push(Swap {
                label,
                bad,
                copy,
                end,
                reason,
            });
        }
        let archived = swap(v1, root.join("archived"), 74, v1, 73);
        let equivalent = swap(v2, root.join("equivalent"), 74, v2, 73);

        // A matching model and AdamW from another run are mutually consistent
        // at 002, but no longer have the parameter identities of this run's 001.
        let paired = swap(v3, root.join("discontinuous"), 2, v1, 2);
        substitute(
            &chunk(&paired, 2),
            "model.bpk",
            0,
            &chunk(v1, 2).join("model.bpk"),
        );

        let original =
            Bytes::from_bytes_vec(fs::read(chunk(v3, 1).join("adam.bpk")).unwrap()).shared();
        let mut edits = Vec::new();
        for case in [
            "wrong-name",
            "foreign-id",
            "missing-id",
            "missing-pair",
            "extra-key",
            "inactive-path",
            "missing-rank",
            "rank",
            "one-time",
            "shape",
            "dtype",
            "nonfinite",
            "negative-second",
            "finite-bit",
            "reordered",
        ] {
            let (bytes, expected) = edit(original.clone(), case);
            let candidate = prefix(v3, root.join(case), 1, false);
            install(&chunk(&candidate, 1), "adam.bpk", 1, &bytes);
            edits.push((case, candidate, expected));
        }
        Self {
            swaps,
            archived,
            equivalent,
            paired,
            edits,
        }
    }

    pub(super) fn check(
        &self,
        op: &mut Operator,
        early: &Path,
        complete: &Path,
        projection: &Path,
    ) {
        for swap in &self.swaps {
            let label = swap.label;
            let end = swap.end.to_string();
            let bad = path(&swap.bad);
            let clean = if swap.end == 1 { early } else { complete };
            op.invoke(
                &format!("adam-check-{label}"),
                &["check", bad],
                Some(swap.reason),
            );
            op.invoke(
                &format!("adam-reopen-{label}"),
                &["train", path(projection), bad, &end],
                Some(swap.reason),
            );
            if swap.end == 1 {
                op.invoke(
                    &format!("adam-continue-{label}"),
                    &["train", path(projection), bad, "2"],
                    Some(swap.reason),
                );
                assert!(!chunk(&swap.bad, 2).try_exists().unwrap());
            }
            op.comparisons(
                &swap.bad,
                clean,
                &swap.copy,
                &end,
                &format!("adam-{label}-"),
                swap.reason,
            );
        }

        op.invoke(
            "adam-discontinuous",
            &["check", path(&self.paired)],
            Some("model parameter IDs or paths changed within campaign"),
        );
        op.invoke(
            "adam-before-change",
            &["compare-prefix", path(&self.paired), path(early), "1"],
            None,
        );
        for (case, candidate, expected) in &self.edits {
            op.invoke(
                &format!("adam-{case}"),
                &["check", path(candidate)],
                expected.as_deref(),
            );
            if expected.is_none() {
                let reason = (*case == "finite-bit")
                    .then_some("AdamW moments differ from continuous reference");
                op.invoke(
                    &format!("adam-compare-{case}"),
                    &["compare-prefix", path(early), path(candidate), "1"],
                    reason,
                );
            }
        }
    }

    pub(super) fn scoring(&self, op: &mut Operator, reference: &Path, outputs: &Path) {
        let lag = &self.swaps.iter().find(|s| s.end == 74).unwrap().bad;
        op.scoring(
            "adam-",
            [&self.archived, &self.equivalent, lag],
            reference,
            outputs,
            LAG,
        );
    }
}
