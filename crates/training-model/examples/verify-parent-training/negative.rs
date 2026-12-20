//! Corrupt one independent copy at a time. Never repair a receipt belonging
//! to an original. A case passes only on the specific rejection being tested.
use super::*;
use burn_pack::{Bytes, DType, Reader, Scalar, Tensor, Writer};
use serde_json::Value;

#[derive(Debug, Clone, Copy)]
enum Entry {
    Start,
    Resume,
    Seal,
    Read,
    AfterSeal,
}

struct CopyCase {
    root: PathBuf,
    plan: Registration,
    receipts: Receipts,
}

fn read(path: &Path) -> Result<Value> {
    serde_json::from_slice(&fs::read(path).map_err(err)?).map_err(err)
}
fn rewrite(path: &Path, value: &Value) -> Result<String> {
    let data = bytes(value)?;
    fs::write(path, &data).map_err(err)?;
    Ok(sha(&data))
}

impl CopyCase {
    fn window(&self, n: usize) -> PathBuf {
        self.root.join(format!("window-{n}"))
    }
    fn reject(&self, entry: Entry, expected: &str) -> Result<String> {
        let pin = &self.plan;
        let r = &self.receipts;
        let outcome = match entry {
            Entry::Start | Entry::Resume | Entry::AfterSeal => pin
                .train(&self.root, r, |_| Err("unexpected publication".into()))
                .map(|_| ()),
            Entry::Seal => pin.seal(&self.root, r).map(|_| ()),
            Entry::Read => pin.read(&self.root, r).map(|_| ()),
        };
        match outcome {
            Err(reason) if reason.contains(expected) => Ok(reason),
            Err(reason) => Err(format!("expected {expected:?}, got {reason:?}")),
            Ok(()) => Err(format!("{entry:?} accepted, expected {expected:?}")),
        }
    }

    // For structural tests only, bind the change all the way to the top,
    // including the following window and seal where present.
    fn change_window(&mut self, n: usize, mut edit: impl FnMut(&mut Value)) -> Result<()> {
        for index in n..=self.receipts.windows.len() {
            let path = self.window(index).join("manifest.json");
            let mut manifest = read(&path)?;
            if index == n {
                edit(&mut manifest);
            } else {
                let previous = json!(self.receipts.windows[index - 2]);
                manifest["parent"] = previous.clone();
                if self.plan.series == Series::B {
                    manifest["call"]["start_sha256"] = previous;
                }
            }
            self.receipts.windows[index - 1] = rewrite(&path, &manifest)?;
        }
        if self.receipts.seal.is_some() {
            let path = self.root.join("seal/seal.json");
            let mut seal = read(&path)?;
            seal["windows"] = json!(self.receipts.windows);
            self.receipts.seal = Some(rewrite(&path, &seal)?);
        }
        Ok(())
    }

    fn repin(&mut self, n: usize, file: usize) -> Result<()> {
        let name = ["model.bpk", "adam.bpk", "forward.json", "source.json"][file];
        let data = fs::read(self.window(n).join(name)).map_err(err)?;
        self.change_window(n, |m| {
            m["payloads"][file] = json!({"name":name,"length":data.len(),"sha256":sha(&data)});
        })
    }

    fn replace_cursor(&mut self, n: usize) -> Result<()> {
        let path = self.window(n).join("source.json");
        let mut source = read(&path)?;
        let stream: Vec<u8> = serde_json::from_value(source["stream"].take()).map_err(err)?;
        let stream = String::from_utf8(stream).map_err(err)?;
        let mut forged = stream.replacen(r#""history":81"#, r#""history":89"#, 1);
        if forged == stream {
            return Err("missing cursor spec".into());
        }
        // Recompute the nested checkpoint hash as well. No forged history
        // is opened. Only these bytes and the trusted Train prefix are used.
        let checkpoint: Value = serde_json::from_str(&forged).map_err(err)?;
        let old = checkpoint["sha256"].as_str().ok_or("missing stream hash")?;
        let (_, tail) = forged
            .split_once(r#""state":"#)
            .ok_or("missing stream state")?;
        let state = tail.strip_suffix('}').ok_or("malformed checkpoint")?;
        forged = forged.replacen(old, &cycle_encoder::sha(state.as_bytes()), 1);
        source["stream"] = json!(forged.into_bytes());
        rewrite(&path, &source)?;
        self.repin(n, 3)
    }
}

struct Fixture<'a> {
    source: &'a Path,
    plan: &'a Registration,
    receipts: &'a Receipts,
    scratch: &'a Path,
}

impl Fixture<'_> {
    fn copy(&self, entry: Entry) -> Result<CopyCase> {
        let mut issued = self.receipts.clone();
        let n = match entry {
            Entry::Start => 0,
            Entry::Resume => 1,
            _ => 2,
        };
        issued.windows.truncate(n);
        if !matches!(entry, Entry::Read | Entry::AfterSeal) {
            issued.seal = None;
        }
        fs::create_dir(self.scratch).map_err(err)?;
        let slots = n + 1 + usize::from(issued.seal.is_some());
        for name in &["registration", "window-1", "window-2", "seal"][..slots] {
            let dir = self.scratch.join(name);
            fs::create_dir(&dir).map_err(err)?;
            for file in fs::read_dir(self.source.join(name)).map_err(err)? {
                let file = file.map_err(err)?;
                fs::copy(file.path(), dir.join(file.file_name())).map_err(err)?;
            }
        }
        Ok(CopyCase {
            root: self.scratch.to_owned(),
            plan: self.plan.clone(),
            receipts: issued,
        })
    }
}

struct Suite {
    cases: BTreeSet<&'static str>,
    max_copy: u64,
}

impl Suite {
    fn case(
        &mut self,
        fixture: &Fixture,
        entry: Entry,
        name: &'static str,
        expected: &str,
        edit: impl FnOnce(&mut CopyCase) -> Result<()>,
    ) -> Result<()> {
        if !self.cases.insert(name) {
            return Err(format!("duplicate negative: {name}"));
        }
        let mut c = fixture.copy(entry)?;
        edit(&mut c)?;
        let before = inventory(&c.root)?;
        self.max_copy = self.max_copy.max(size(&before));
        let input = sha(&bytes(&(&before, &c.plan, &c.receipts))?);
        eprintln!(
            "{}",
            json!({"attempt":name,"entry":format!("{entry:?}"),"input":input,
            "external":c.receipts,"copy_bytes":size(&before),"unix_ms":time_ms()})
        );
        let error = c
            .reject(entry, expected)
            .map_err(|e| format!("{name}: {e}"))?;
        if inventory(&c.root)? != before {
            return Err(format!("modified rejected input in {name}"));
        }
        eprintln!(
            "{}",
            json!({"rejected":name,"reason":error,"unchanged":true,"new_publications":0})
        );
        fs::remove_dir_all(&c.root).map_err(err)?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Mutation {
    DuplicateId,
    MissingId,
    WrongId,
    WrongPath,
    Shape,
    Dtype,
    Rank,
    Time,
    Missing,
    Extra,
    Nonfinite,
    Negative,
    OneBit,
    Reorder,
    NoGradient,
}

fn pack(path: &Path, model: bool, mutation: Mutation) -> Result<()> {
    use Mutation::*;
    let raw = fs::read(path).map_err(err)?;
    let reader = Reader::from_bytes(Bytes::from_bytes_vec(raw)).map_err(err)?;
    let mut meta = reader.metadata().clone();
    let mut scalars = reader.scalars().clone();
    let mut tensors = reader.into_tensors().map_err(err)?;
    let id = if model {
        tensors
            .iter()
            .find(|t| t.name == "encoder.weight")
            .and_then(|t| t.param_id)
            .ok_or("missing encoder weight")?
    } else {
        meta.iter()
            .find(|(_, v)| *v == "encoder.weight")
            .ok_or("missing AdamW path")?
            .0
            .parse::<u64>()
            .map_err(err)?
    };
    let moment = if matches!(mutation, Negative) { 2 } else { 1 };
    let name = if model {
        "encoder.weight".to_string()
    } else {
        format!("{id}.momentum.moment_{moment}")
    };
    let index = tensors
        .iter()
        .position(|t| t.name == name)
        .ok_or("missing test tensor")?;
    match mutation {
        DuplicateId => {
            tensors[index].param_id = tensors.iter().filter_map(|t| t.param_id).find(|v| *v != id)
        }
        MissingId => tensors[index].param_id = None,
        WrongId => tensors[index].param_id = Some(id ^ 1),
        WrongPath => {
            meta.insert(id.to_string(), "encoder.bias".into());
        }
        Shape => tensors[index].shape = [128, 32].into(),
        Dtype => tensors[index].dtype = DType::I32,
        Rank => {
            scalars.insert(format!("{id}.__rank"), Scalar::UInt(1));
        }
        Time => {
            scalars.insert(format!("{id}.momentum.time"), Scalar::UInt(0));
        }
        Missing => {
            tensors.remove(index);
        }
        Extra => {
            let mut extra = tensors[index].clone();
            extra.name.push_str(".extra");
            tensors.push(extra);
        }
        Reorder => tensors.reverse(),
        Nonfinite | Negative | OneBit | NoGradient => {
            let tensor = &tensors[index];
            let mut raw = tensor.to_bytes().map_err(err)?.to_vec();
            match mutation {
                Nonfinite => raw[..4].copy_from_slice(&f32::NAN.to_le_bytes()),
                Negative => raw[..4].copy_from_slice(&(-1f32).to_le_bytes()),
                NoGradient => raw.fill(0),
                _ => raw[0] ^= 1,
            }
            tensors[index] = Tensor::new(
                name,
                tensor.dtype,
                tensor.shape.clone(),
                tensor.param_id,
                Bytes::from_bytes_vec(raw),
            );
        }
    }
    if !matches!(mutation, Reorder) {
        tensors.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let mut writer = Writer::new(tensors);
    for (k, v) in meta {
        writer = writer.with_metadata(&k, &v);
    }
    for (k, v) in scalars {
        writer = writer.with_scalar(&k, v);
    }
    fs::write(path, &writer.into_bytes().map_err(err)?[..]).map_err(err)
}

fn external(s: &mut Suite, a: &Fixture, b: &Fixture) -> Result<()> {
    use Entry::*;
    let wrong = sha(b"wrong");
    s.case(
        a,
        Start,
        "first_missing_registration",
        "invalid external",
        |c| {
            c.receipts.registration.clear();
            Ok(())
        },
    )?;
    s.case(
        a,
        Start,
        "first_wrong_registration",
        "raw digest mismatch: registration",
        |c| {
            c.receipts.registration = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Start,
        "first_wrong_implementation",
        "implementation pin mismatch",
        |c| {
            c.plan.binding.source_table = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Start,
        "first_wrong_executable",
        "executable pin mismatch",
        |c| {
            c.plan.binding.executable = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Start,
        "first_wrong_profile",
        "registration configuration",
        |c| {
            c.plan.binding.profile = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Start,
        "first_changed_qualification",
        "unapproved authority",
        |c| {
            c.plan.qualification = "QUALIFIED".into();
            Ok(())
        },
    )?;
    s.case(a, Start, "unknown_staging", "unexpected entry", |c| {
        fs::create_dir(c.root.join(".emo-checkpoint-other")).map_err(err)
    })?;
    s.case(b, Resume, "resume_missing_first", "invalid external", |c| {
        c.receipts.windows[0].clear();
        Ok(())
    })?;
    s.case(
        b,
        Resume,
        "resume_wrong_first",
        "raw digest mismatch: manifest",
        |c| {
            c.receipts.windows[0] = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        b,
        Resume,
        "resume_wrong_registration",
        "raw digest mismatch: registration",
        |c| {
            c.receipts.registration = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        b,
        Resume,
        "resume_wrong_executable",
        "executable pin mismatch",
        |c| {
            c.plan.binding.executable = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        b,
        Resume,
        "resume_missing_initial_window",
        "missing entry",
        |c| fs::remove_dir_all(c.window(1)).map_err(err),
    )?;
    s.case(
        b,
        Resume,
        "resume_already_published",
        "unexpected entry",
        |c| fs::create_dir(c.window(2)).map_err(err),
    )?;
    s.case(
        b,
        AfterSeal,
        "post_seal_training",
        "not a resumable boundary",
        |_| Ok(()),
    )?;
    s.case(
        b,
        AfterSeal,
        "stale_resume_after_seal",
        "unexpected entry",
        |c| {
            c.receipts.windows.truncate(1);
            c.receipts.seal = None;
            Ok(())
        },
    )?;
    s.case(
        a,
        Seal,
        "seal_missing_terminal",
        "expected complete unsealed",
        |c| {
            c.receipts.windows.pop();
            Ok(())
        },
    )?;
    s.case(
        a,
        Seal,
        "seal_wrong_terminal",
        "raw digest mismatch: manifest",
        |c| {
            c.receipts.windows[1] = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Seal,
        "seal_wrong_registration",
        "raw digest mismatch: registration",
        |c| {
            c.receipts.registration = wrong.clone();
            Ok(())
        },
    )?;
    s.case(a, Seal, "seal_early", "missing entry", |c| {
        fs::remove_dir_all(c.window(2)).map_err(err)
    })?;
    s.case(a, Seal, "seal_duplicate", "unexpected entry", |c| {
        fs::create_dir(c.root.join("seal")).map_err(err)
    })?;
    s.case(
        a,
        Read,
        "missing_external_seal",
        "sealed receipts required",
        |c| {
            c.receipts.seal = None;
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "wrong_external_seal",
        "raw digest mismatch: seal",
        |c| {
            c.receipts.seal = Some(wrong.clone());
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "missing_external_terminal",
        "sealed receipts required",
        |c| {
            c.receipts.windows.pop();
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "wrong_external_terminal",
        "raw digest mismatch: manifest",
        |c| {
            c.receipts.windows[1] = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "missing_external_registration",
        "invalid external",
        |c| {
            c.receipts.registration.clear();
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "wrong_external_registration",
        "raw digest mismatch: registration",
        |c| {
            c.receipts.registration = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "wrong_reader_executable",
        "executable pin mismatch",
        |c| {
            c.plan.binding.executable = wrong.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "wrong_reader_source",
        "implementation pin mismatch",
        |c| {
            c.plan.sources.remove("Cargo.lock");
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "stale_predecessor",
        "raw digest mismatch: manifest",
        |c| {
            c.receipts.windows[0] = wrong.clone();
            Ok(())
        },
    )?;
    s.case(a, Read, "unsealed", "missing entry", |c| {
        fs::remove_dir_all(c.root.join("seal")).map_err(err)
    })?;
    s.case(a, Read, "missing_predecessor", "missing entry", |c| {
        fs::remove_dir_all(c.window(1)).map_err(err)
    })?;
    s.case(
        a,
        Read,
        "altered_predecessor",
        "raw digest mismatch: manifest",
        |c| fs::write(c.window(1).join("manifest.json"), b"{}").map_err(err),
    )?;
    s.case(a, Read, "wrong_run", "registration differs", |c| {
        c.plan.run_id = "other".into();
        Ok(())
    })?;
    s.case(
        b,
        Read,
        "comparison_cannot_be_parent",
        "comparison series",
        |_| Ok(()),
    )?;
    s.case(
        b,
        Read,
        "numerically_equal_other_run",
        "raw digest mismatch: registration",
        |c| {
            c.plan = a.plan.clone();
            c.receipts = a.receipts.clone();
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "same_model_other_pack",
        "raw digest mismatch: model",
        |c| pack(&c.window(2).join("model.bpk"), true, Mutation::Reorder),
    )?;
    s.case(a, Read, "payload_bit", "raw digest mismatch: model", |c| {
        pack(&c.window(1).join("model.bpk"), true, Mutation::OneBit)
    })?;
    s.case(a, Read, "extra_file", "unexpected entry", |c| {
        fs::write(c.window(1).join("extra"), b"x").map_err(err)
    })?;
    for (name, hard) in [("symlink", false), ("hardlink", true)] {
        s.case(a, Read, name, "regular file", |c| {
            let linked = c.window(1).join("source.json");
            let target = c.window(2).join("source.json");
            fs::remove_file(&linked).map_err(err)?;
            if hard {
                fs::hard_link(target, linked)
            } else {
                std::os::unix::fs::symlink(target, linked)
            }
            .map_err(err)
        })?;
    }
    s.case(a, Read, "oversized_json", "invalid file length", |c| {
        fs::File::options()
            .write(true)
            .open(c.window(1).join("source.json"))
            .map_err(err)?
            .set_len((1 << 20) + 1)
            .map_err(err)
    })?;
    Ok(())
}

fn structural(s: &mut Suite, a: &Fixture, b: &Fixture) -> Result<()> {
    use Entry::*;
    s.case(
        a,
        Read,
        "rehash_seal_authority",
        "seal content mismatch",
        |c| {
            let p = c.root.join("seal/seal.json");
            let mut seal = read(&p)?;
            seal["live"] = json!(true);
            c.receipts.seal = Some(rewrite(&p, &seal)?);
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "rehash_registration_authority",
        "registration differs",
        |c| {
            let p = c.root.join("registration/registration.json");
            let mut reg = read(&p)?;
            reg["evaluation"] = json!(true);
            c.receipts.registration = rewrite(&p, &reg)?;
            Ok(())
        },
    )?;
    s.case(
        a,
        Read,
        "rehash_predecessor",
        "window origin or predecessor",
        |c| c.change_window(2, |m| m["parent"] = json!(sha(b"other"))),
    )?;
    s.case(a, Read, "rehash_call", "training call mismatch", |c| {
        c.change_window(2, |m| m["call"]["start_boundary"] = json!(1))
    })?;
    s.case(a, Read, "rehash_clock", "window schedule", |c| {
        c.change_window(1, |m| m["end_tick"] = json!(201))
    })?;
    s.case(a, Read, "rehash_length", "payload length mismatch", |c| {
        c.change_window(1, |m| m["payloads"][3]["length"] = json!(7))
    })?;
    s.case(
        a,
        Read,
        "rehash_swap_source",
        "source prefix mismatch",
        |c| {
            let first = c.window(1).join("source.json");
            let second = c.window(2).join("source.json");
            let first_bytes = fs::read(&first).map_err(err)?;
            fs::copy(&second, &first).map_err(err)?;
            fs::write(second, first_bytes).map_err(err)?;
            c.repin(1, 3)?;
            c.repin(2, 3)
        },
    )?;
    s.case(
        b,
        Resume,
        "rehash_forged_internal_spec",
        "source prefix mismatch",
        |c| c.replace_cursor(1),
    )?;
    s.case(a, Read, "rehash_counts", "observation denominator", |c| {
        let prior = read(&c.window(1).join("manifest.json"))?;
        let other = read(&c.window(2).join("manifest.json"))?;
        if prior["counts"] == other["counts"] {
            return Err("count transfer is a no-op".into());
        }
        c.change_window(1, |m| m["counts"] = other["counts"].clone())
    })?;
    for (name, loss) in [
        ("rehash_negative_loss", -0.5_f32),
        ("rehash_nonfinite_loss", f32::INFINITY),
    ] {
        s.case(a, Seal, name, "invalid loss", |c| {
            c.change_window(1, |m| m["loss_bits"] = json!(loss.to_bits()))
        })?;
    }
    s.case(a, Read, "rehash_wrong_quarters", "bad pool state", |c| {
        let p = c.window(1).join("forward.json");
        let mut f = read(&p)?;
        f["pools"][1]["counts"] = json!([149, 51, 0, 0]);
        rewrite(&p, &f)?;
        c.repin(1, 2)
    })?;
    s.case(a, Read, "rehash_slow_hidden", "slow hidden state", |c| {
        let p = c.window(1).join("forward.json");
        let mut f = read(&p)?;
        f["h"][2][0] = json!(0.01);
        rewrite(&p, &f)?;
        c.repin(1, 2)
    })?;
    s.case(
        a,
        Read,
        "rehash_projection",
        "model or projection digest",
        |c| c.change_window(1, |m| m["projection"] = json!(sha(b"other"))),
    )?;
    s.case(
        a,
        Read,
        "rehash_archived_ids",
        "model IDs or paths changed",
        |c| c.change_window(2, |m| m["layout"]["encoder.weight"]["id"] = json!(0)),
    )?;
    Ok(())
}

fn tensor_cases(s: &mut Suite, a: &Fixture, b: &Fixture) -> Result<()> {
    use Entry::*;
    use Mutation::*;
    for (name, mutation, reason) in [
        ("duplicate_model_id", DuplicateId, "duplicate model ID"),
        ("missing_model_id", MissingId, "missing model ID"),
        ("model_shape", Shape, "dtype/shape/size"),
        ("model_dtype", Dtype, "dtype/shape/size"),
        ("model_nonfinite", Nonfinite, "nonfinite tensor"),
        ("model_missing", Missing, "model metadata or path count"),
        ("model_extra", Extra, "model metadata or path count"),
    ] {
        s.case(a, Read, name, reason, |c| {
            pack(&c.window(1).join("model.bpk"), true, mutation)?;
            c.repin(1, 0)
        })?;
    }
    for (name, mutation, reason) in [
        ("moment_id", WrongId, "AdamW moment ID"),
        ("moment_path", WrongPath, "AdamW ID/path"),
        ("moment_missing", Missing, "missing AdamW moment"),
        ("moment_extra", Extra, "unexpected AdamW path"),
        ("moment_rank", Rank, "AdamW __rank"),
        ("moment_shape", Shape, "dtype/shape/size"),
        ("moment_dtype", Dtype, "dtype/shape/size"),
        ("moment_clock", Time, "AdamW momentum.time"),
        ("moment_nonfinite", Nonfinite, "nonfinite tensor"),
        ("moment_negative_second", Negative, "negative second moment"),
        (
            "moment_gradient_missing",
            NoGradient,
            "missing projection gradient",
        ),
    ] {
        s.case(b, Resume, name, reason, |c| {
            pack(&c.window(1).join("adam.bpk"), false, mutation)?;
            c.repin(1, 1)
        })?;
    }
    for (name, from, to) in [("adam_2_to_1", 2, 1), ("adam_1_to_2", 1, 2)] {
        s.case(a, Seal, name, "AdamW momentum.time", |c| {
            fs::copy(
                c.window(from).join("adam.bpk"),
                c.window(to).join("adam.bpk"),
            )
            .map_err(err)?;
            c.repin(to, 1)
        })?;
    }
    s.case(
        a,
        Read,
        "external_finite_moment_bit",
        "raw digest mismatch: adam",
        |c| pack(&c.window(2).join("adam.bpk"), false, OneBit),
    )?;

    // Valid shape, valid clock and a finite one-bit difference. Even a fully
    // rehashed copy with valid structure must differ from the other series.
    let mut altered = a.copy(Read)?;
    pack(&altered.window(2).join("adam.bpk"), false, OneBit)?;
    altered.repin(2, 1)?;
    let before = inventory(&altered.root)?;
    let mut changed = altered.plan.audit(&altered.root, &altered.receipts)?;
    let reference = b.plan.audit(b.source, b.receipts)?;
    let actual = changed.windows[1].moments.clone();
    let expected = &reference.windows[1].moments;
    changed.windows[1].moments = expected.clone();
    if actual == *expected || changed != reference || before != inventory(&altered.root)? {
        return Err("finite moment bit was not isolated by semantic comparison".into());
    }
    eprintln!(
        "{}",
        json!({"rejected":"finite_moment_semantic_comparison","actual":actual,
        "reference":expected,"external":altered.receipts,"unchanged":true,"new_publications":0})
    );
    fs::remove_dir_all(&altered.root).map_err(err)
}

pub(super) fn verify(
    a: &Path,
    b: &Path,
    ap: &Registration,
    bp: &Registration,
    ar: &Receipts,
    br: &Receipts,
    scratch: &Path,
) -> Result<usize> {
    let a = Fixture {
        source: a,
        plan: ap,
        receipts: ar,
        scratch,
    };
    let b = Fixture {
        source: b,
        plan: bp,
        receipts: br,
        scratch,
    };
    let mut s = Suite {
        cases: BTreeSet::new(),
        max_copy: 0,
    };
    external(&mut s, &a, &b)?;
    let external_count = s.cases.len();
    structural(&mut s, &a, &b)?;
    let structural_count = s.cases.len() - external_count;
    tensor_cases(&mut s, &a, &b)?;
    let tensor_count = s.cases.len() - external_count - structural_count;
    eprintln!(
        "{}",
        json!({"external":external_count,"structure":structural_count,
        "tensor_cases":tensor_count,"semantic_comparison":1,"max_copy_bytes":s.max_copy})
    );
    if (external_count, structural_count, tensor_count) != (41, 15, 21) {
        return Err("required negative case missing".into());
    }
    Ok(s.cases.len() + 1)
}
