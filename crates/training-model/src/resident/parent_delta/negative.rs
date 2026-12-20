//! Negative controls use only in-memory changes and isolated small copies.
//! Each rejection must reach the intended check, after a valid control.
use super::{
    Result,
    archive::{Binding, Issued, check_receipts, retain},
    bare, compare,
    records::{Manifest, Pin, Plan, Route},
    run, sha,
    storage::{self, create, decode, encode, load, read, save, store},
};
use crate::resident::{
    body_delta::{Head, Life, Parent},
    parent_training::{Receipts, Series},
};
use burn::{
    module::Param,
    tensor::{Device, Tensor, TensorData},
};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Default)]
struct Checks(Vec<Value>);

impl Checks {
    fn reject<T>(&mut self, name: &str, result: Result<T>, expected: &str) -> Result<()> {
        let actual = result
            .err()
            .ok_or_else(|| format!("{name} wrongly accepted"))?;
        let record = json!({"negative":name,"expected":expected,"actual":actual});
        eprintln!("{record}");
        // Serde appends line and column information to field errors.
        if actual != expected
            && !(expected.starts_with("invalid record ")
                && actual.starts_with(expected)
                && actual[expected.len()..].starts_with(" at line "))
        {
            return Err(format!("different rejection {record}"));
        }
        self.0.push(record);
        Ok(())
    }

    fn receipts(&mut self, root: &Path, plan: &Plan, issued: &Issued) -> Result<()> {
        let caller = root.join("caller");
        let a = root.join("A");
        let checks = root.join("checks");
        let sealed = &issued.receipts;
        check_receipts(&caller, sealed)?;
        let names = [
            "registration.json",
            "window-1.json",
            "window-2.json",
            "seal.json",
        ];
        for (i, name) in names.iter().enumerate() {
            let copy = checks.join(format!("receipt-{i}"));
            create(&copy)?;
            for earlier in &names[..i] {
                store(&copy.join(earlier), &read(&caller.join(earlier))?)?;
            }
            let missing = format!("missing issue {name}");
            self.reject(&missing, check_receipts(&copy, sealed), &missing)?;
            let mut altered: Receipts = load(&caller.join(name))?;
            let other = sha(b"other publication");
            match i {
                0 => altered.registration = other,
                1 | 2 => altered.windows[i - 1] = other,
                _ => altered.seal = Some(other),
            }
            save(&copy.join(name), &altered)?;
            self.reject(
                &format!("different issue {name}"),
                check_receipts(&copy, sealed),
                &format!("receipt mismatch {name}"),
            )?;
        }
        let collision = checks.join("retain");
        create(&collision)?;
        save(&collision.join("seal.json"), sealed)?;
        let before = storage::inventory(&collision)?;
        self.reject(
            "seal receipt cannot be retained",
            retain(&collision, sealed),
            "record exists",
        )?;
        if storage::inventory(&collision)? != before {
            return Err("retain failure changed files".into());
        }

        let mut other = plan.parent.clone();
        other.series = Series::B;
        self.reject(
            "B read",
            other.read(&a, sealed),
            "comparison series cannot supply the parent",
        )?;
        self.reject(
            "B direct",
            other.train_designated(&a, sealed, |_| Err("unexpected publication".into())),
            "only A can release a live model",
        )?;
        other = plan.parent.clone();
        other.run_id.push_str("-other");
        self.reject(
            "another run",
            other.read(&a, sealed),
            "registration differs from caller",
        )?;
        let unsealed = Receipts {
            seal: None,
            ..sealed.clone()
        };
        self.reject(
            "unsealed",
            plan.parent.read(&a, &unsealed),
            "sealed receipts required",
        )?;
        self.reject(
            "sealed cannot train",
            plan.parent
                .train_designated(&a, sealed, |_| Err("unexpected publication".into())),
            "not a resumable boundary",
        )?;
        Ok(())
    }

    fn metadata(
        &mut self,
        binding: &Binding<'_>,
        parent: &Parent,
        pin: &Pin,
        raw: &[u8],
        body: &[u8],
    ) -> Result<()> {
        let m: Manifest = decode(raw)?;
        let repin = |bytes: &[u8]| Pin {
            manifest: sha(bytes),
            body: pin.body.clone(),
        };
        let verify = |data: &[u8]| binding.restore(parent, &repin(data), data, body);
        verify(raw)?;
        let mut forged = m.clone();
        forged.receipts.registration = sha(b"other parent registration");
        let forged = encode(&forged)?;
        if repin(&forged).manifest == pin.manifest || repin(&forged).body != sha(body) {
            return Err("invalid provenance control".into());
        }
        self.reject(
            "alter parent provenance, keep pin",
            binding.restore(parent, pin, &forged, body),
            "manifest SHA",
        )?;
        self.reject(
            "alter only parent provenance, repin",
            verify(&forged),
            "head parent",
        )?;
        eprintln!(
            "rehashed H1 {} unchanged body {}",
            repin(&forged).manifest,
            pin.body
        );

        let mut wrong = m.clone();
        wrong.plan = sha(b"other approved plan");
        self.reject(
            "different plan repinned",
            verify(&encode(&wrong)?),
            "head plan",
        )?;
        wrong = m.clone();
        wrong.previous = Some(sha(b"other generation"));
        self.reject(
            "different predecessor repinned",
            verify(&encode(&wrong)?),
            "head predecessor",
        )?;
        wrong = m.clone();
        wrong.run_id.push_str("-other");
        self.reject(
            "different run repinned",
            verify(&encode(&wrong)?),
            "head run",
        )?;
        wrong = m.clone();
        wrong.fit.as_mut().ok_or("missing H1 training")?.last_tick = 29;
        self.reject(
            "early H1 metadata repinned",
            verify(&encode(&wrong)?),
            "teacher origin or availability",
        )?;
        self.reject(
            "early batch",
            run::require_complete(29, 20),
            "teacher unavailable",
        )?;

        let text = std::str::from_utf8(raw).map_err(super::err)?;
        for (name, replacement, reason) in [
            (
                "missing field",
                "",
                "invalid record missing field `generation`",
            ),
            (
                "duplicate field",
                "\"generation\":1,\"generation\":1,",
                "invalid record duplicate field `generation`",
            ),
        ] {
            let bad = text.replacen("\"generation\":1,", replacement, 1);
            self.reject(name, verify(bad.as_bytes()), reason)?;
        }
        let extra = text.replacen("\"generation\":1,", "\"generation\":1,\"unexpected\":1,", 1);
        // The list of known keys in serde's diagnostic is not the contract.
        let reject_extra = verify(extra.as_bytes()).map_err(|e| {
            if e.starts_with("invalid record unknown field `unexpected`") {
                "unexpected field".to_owned()
            } else {
                e
            }
        });
        self.reject("extra field", reject_extra, "unexpected field")?;
        let mut damaged = body.to_vec();
        let last = damaged.last_mut().ok_or("empty body")?;
        *last ^= 1;
        self.reject(
            "body bit",
            binding.restore(parent, pin, raw, &damaged),
            "head bytes",
        )?;
        let mut stale = pin.clone();
        stale.body = sha(b"wrong body");
        self.reject(
            "body SHA",
            binding.restore(parent, &stale, raw, body),
            "head bytes",
        )?;
        self.reject(
            "overlong body",
            binding.restore(parent, pin, raw, &vec![0; storage::LIMIT + 1]),
            "record size",
        )?;
        Ok(())
    }

    fn alternate(&mut self, plan: &Plan, parent: &Parent, head: &Head) -> Result<()> {
        let before = run::measure(parent)?;
        let mut copy = parent.frozen_model().clone();
        let mut w = crate::values(copy.encoder.weight.val());
        w[0] = if w[0] == 1. { 0. } else { 1. };
        copy.encoder.weight = Param::from_tensor(Tensor::from_data(
            TensorData::new(w, [32, 128]),
            &Device::flex(),
        ));
        let other = Parent::new(copy)?;
        let changed = run::measure(&other)?;
        let differences: Vec<_> = before
            .paths
            .iter()
            .filter_map(|(path, value)| {
                (changed.paths.get(path) != Some(value)).then_some(path.as_str())
            })
            .collect();
        if differences != ["encoder.weight"]
            || before.digests.weights == changed.digests.weights
            || before.digests.projection == changed.digests.projection
        {
            return Err("other parent not distinct".into());
        }
        let correct = head.save()?;
        let separate = Head::new(&other).save()?;
        let foreign = Head::restore(&other, &separate.bytes, &separate.sha256)?;
        self.reject(
            "H1 on other parent",
            Head::restore(&other, &correct.bytes, &correct.sha256),
            "版・契約・親が不一致",
        )?;
        self.reject(
            "other head on A",
            Head::restore(parent, &separate.bytes, &separate.sha256),
            "版・契約・親が不一致",
        )?;

        plan.admit(
            &Plan::prospective(plan.supervisor, plan.started_ns)?,
            |spec| {
                let mut life = Life::new(parent, spec)?;
                life.advance()?;
                life.issue(head)?;
                self.reject(
                    "foreign issue on A",
                    life.issue(&foreign),
                    "親または起点が不一致",
                )?;
                let mut alt = Life::new(&other, spec)?;
                alt.advance()?;
                self.reject(
                    "H1 issue on other parent",
                    alt.issue(head),
                    "親または起点が不一致",
                )
            },
        )?;
        if run::measure(parent)? != before {
            return Err("alternate changed designated parent".into());
        }
        eprintln!(
            "negative only {} vs {} differing path encoder.weight",
            before.digests.weights, changed.digests.weights
        );
        Ok(())
    }

    fn compare(&mut self, plan: &Plan, d: &Route, r: &Route) -> Result<()> {
        compare::verify(plan, d, r)?;
        let mut check = |name: &str, reason: &str, mutate: fn(&mut Route)| {
            let mut altered = r.clone();
            mutate(&mut altered);
            self.reject(name, compare::verify(plan, d, &altered), reason)
        };
        check("missing point", "point count", |a| {
            a.h0.remove(0);
        })?;
        check("duplicate point", "origin sequence", |a| {
            a.h0[1] = a.h0[0].clone()
        })?;
        check("source swap", "origin binding", |a| {
            a.h0[1].source_sha256 = a.h0[0].source_sha256.clone()
        })?;
        check("request swap", "request or width", |a| {
            a.h1[20].predictions.swap(0, 1)
        })?;
        check("pool bit", "forward comparison", |a| {
            let p = &mut a.h0[0];
            p.before.pools[0].sum[0] ^= 1;
            p.after.pools[0].sum[0] ^= 1;
        })?;
        check("hidden bit", "forward comparison", |a| {
            let p = &mut a.h1[20];
            p.before.h[0][0] ^= 1;
            p.after.h[0][0] ^= 1;
        })?;
        check("transition bit", "forecast features", |a| {
            a.h1[0].predictions[0].features[16] ^= 1
        })?;
        check("parent bit", "parent forecast", |a| {
            a.h0[0].predictions[0].parent[2] ^= 1;
            a.h0[0].predictions[0].values[2] ^= 1;
        })?;
        check("preserved bit", "maintained outputs", |a| {
            a.h0[0].predictions[0].values[2] ^= 1
        })?;
        check("mask", "current mask or value", |a| {
            let x = &mut a.h0[0].current[0];
            *x = x.is_none().then_some(0);
        })?;
        let mut other = d.clone();
        other.summary.fit.as_mut().ok_or("absent fit")?.valid += 1;
        self.reject(
            "global count",
            compare::verify(plan, &other, r),
            "row counts or clocks",
        )?;
        Ok(())
    }
}

pub(super) fn verify(
    root: &Path,
    plan: &Plan,
    issued: &Issued,
    d: &Route,
    r: &Route,
) -> Result<usize> {
    let mut checks = Checks::default();
    checks.receipts(root, plan, issued)?;
    // A separate read-only control in the supervisor, never a source for
    // either child path. No optimizer update, new seal, or new parent.
    let frozen = plan.parent.read(&root.join("A"), &issued.receipts)?;
    if frozen.evidence() != &d.summary.evidence {
        return Err("negative baseline".into());
    }
    let parent = Parent::new(frozen.model().clone())?;
    let binding = Binding {
        plan,
        receipts: &issued.receipts,
        model: &d.summary.measures[0].digests,
        previous: Some(&issued.heads[0]),
    };
    let zero = root.join("h0");
    let one = root.join("h1");
    let head = binding.load_from(&one, &parent, &issued.heads[1])?;
    checks.reject(
        "H0 used for H1",
        binding.load_from(&zero, &parent, &issued.heads[0]),
        "head generation",
    )?;
    let initial = Binding {
        previous: None,
        ..binding
    };
    checks.reject(
        "H1 used for H0",
        initial.load_from(&one, &parent, &issued.heads[1]),
        "head generation",
    )?;
    if head.save()?.sha256 != bare(&issued.heads[1].body)? {
        return Err("wrong H1 control".into());
    }
    checks.metadata(
        &binding,
        &parent,
        &issued.heads[1],
        &read(&one.join("manifest.json"))?,
        &read(&one.join("head.bin"))?,
    )?;
    checks.alternate(plan, &parent, &head)?;
    checks.compare(plan, d, r)?;
    save(&root.join("checks/negative.json"), &checks.0)?;
    Ok(checks.0.len())
}
