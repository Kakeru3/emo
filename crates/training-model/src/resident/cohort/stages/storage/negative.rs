//! On the issued series. No writes, no new training or observations. Check
//! the *specific* refusal, including inner checks on copies with fresh pins.
use super::*;
type Archive<'a> = (&'a Path, &'a Path, &'a str);

#[derive(Default)]
struct Rejections(BTreeSet<String>);
impl Rejections {
    fn require<T>(&mut self, name: &str, result: Result<T>, wanted: &str) -> Result<()> {
        match result {
            Err(reason) if reason == wanted && self.0.insert(name.into()) => Ok(()),
            Err(reason) => Err(format!(
                "negative {name} rejected early or twice ({reason})"
            )),
            Ok(_) => Err(format!("negative {name} accepted")),
        }
    }
    fn payloads(&mut self, prefix: &Prefix) -> Result<()> {
        let boundary = &prefix.receipt.boundaries[0];
        let files = &prefix.windows[0].files;
        for (name, pin) in &boundary.files {
            let mut bytes = files[name].clone();
            let at = bytes.len() / 2;
            bytes[at] ^= 1;
            self.require(
                &format!("outer-bit-{name}"),
                pin.check(&bytes),
                "payload identity",
            )?;
        }
        let mut forward: serde_json::Value = decode(&files["forward.json"])?;
        let first = forward.pointer_mut("/h/0/0").ok_or("hidden record")?;
        let bits = u32::try_from(first.as_u64().ok_or("hidden bits")?).map_err(err)? ^ 1;
        if !f32::from_bits(bits).is_finite() {
            return Err("expected finite variation".into());
        }
        *first = bits.into();
        self.require(
            "finite-hidden-external",
            boundary.files["forward.json"].check(&encode(&forward)?),
            "payload identity",
        )
    }
    fn ownership(&mut self, a: &Prefix, b: &Prefix, root: &Path) -> Result<()> {
        let zero = a.receipt.prefix(0);
        let first = &a.receipt.boundaries[0];
        let other = &b.receipt.boundaries[0];
        let at = root.join("fast1");
        self.require(
            "different-series-files",
            Window::load(&at, &b.receipt.prefix(0), other),
            "payload identity",
        )?;
        let raw = read(&at.join("manifest.json"), MIB)?;
        first.manifest.check(&raw)?;
        let manifest: Manifest = decode(&raw)?;
        self.require(
            "late-manifest",
            a.receipt.boundaries[1].manifest.check(&raw),
            "payload identity",
        )?;
        let mut edited = manifest.clone();
        edited.origin.id = b.plan.id.clone();
        self.rebound("rebound-series", &zero, first, &edited)?;
        edited = manifest.clone();
        edited.origin.history.push(first.manifest.sha256.clone());
        self.rebound("rebound-history", &zero, first, &edited)?;
        edited = manifest.clone();
        edited.origin.call.op = Operation::Inspect;
        self.rebound("rebound-command", &zero, first, &edited)?;
        edited = manifest.clone();
        edited.origin.candidate = true;
        self.rebound("rebound-candidate", &zero, first, &edited)?;
        edited = manifest;
        edited.origin.last = 400;
        self.rebound("rebound-tick", &zero, first, &edited)?;
        let mut swapped = a.receipt.clone();
        swapped.boundaries.swap(0, 1);
        let before = swapped.prefix(0);
        self.require(
            "inverted-order",
            before.grant(swapped.boundaries[0].step, &edited.origin.call),
            "boundary order",
        )
    }
    fn rebound(
        &mut self,
        label: &str,
        before: &Receipt,
        first: &Boundary,
        forged: &Manifest,
    ) -> Result<()> {
        let changed = encode(forged)?;
        let mut reissued = before.clone();
        let mut record = first.clone();
        record.manifest = Pin::new(&changed);
        reissued.boundaries.push(record);
        let receipt = encode(&reissued)?;
        let outer = sha(&receipt);
        let decoded: Receipt = decode(&receipt)?;
        let pin = &decoded.boundaries[0];
        if hash(&decoded)? != outer || pin.manifest == first.manifest {
            return Err("rebound fixture".into());
        }
        pin.manifest.check(&changed)?;
        let manifest: Manifest = decode(&changed)?;
        self.require(
            label,
            manifest.authenticate(before, pin),
            "manifest origin or ownership",
        )
    }

    fn inner(&mut self, c: &Context, a: &Prefix) -> Result<()> {
        for (i, w) in a.windows.iter().take(2).enumerate() {
            let prior = a.windows[..i].last();
            let names = engine::negatives(
                &c.registry,
                &w.grant,
                &w.files,
                &w.summary,
                prior.map(|v| &v.summary),
                prior.map(|v| &v.files),
            )?;
            let mut expected = vec![
                "publication",
                "nonfinite-loss",
                "negative-loss",
                "finite-loss",
                "step",
                "denominator",
                "mask",
                "role",
                "horizon",
                "next",
                "chain",
                "state",
                "training-point",
                "pool-history",
                "early-slow",
                "quarters",
                "unwritten-quarter",
                "nonfinite-hidden",
                "finite-hidden",
            ];
            if i == 1 {
                expected.extend(["old-source", "old-optimizer", "old-model"]);
            }
            let required = expected
                .into_iter()
                .map(|s| format!("{}-{s}", w.grant.step.key()))
                .collect::<BTreeSet<_>>();
            if names.len() != required.len()
                || names.into_iter().collect::<BTreeSet<_>>() != required
                || !self.0.is_disjoint(&required)
            {
                return Err("unexpected inner rejection coverage".into());
            }
            self.0.extend(required);
        }
        Ok(())
    }
}

pub(in crate::resident::cohort::stages) fn challenge(
    c: &Context,
    a: Archive<'_>,
    b: Archive<'_>,
    fast: &infer::Report,
) -> Result<Vec<String>> {
    let mut refused = Rejections::default();
    let (ar, ao, ap) = a;
    let (br, bo, bp) = b;
    // Public entry points. A missing authority must be refused before a
    // saved state is reconstructed, even for the read-only operation.
    refused.require(
        "advance-cross-expected",
        advance(ar, ao, bp, Step::Mid),
        "missing external receipt",
    )?;
    refused.require(
        "inspect-cross-expected",
        inspect(br, bo, ap),
        "missing external receipt",
    )?;
    refused.require(
        "replay-cross-expected",
        replay(ar, ao, bp, Step::Fast),
        "missing external receipt",
    )?;
    refused.require(
        "inspect-no-expected",
        inspect(ar, ao, ""),
        "expected SHA-256",
    )?;
    refused.require(
        "advance-check-slow",
        advance(ar, ao, ap, Step::Slow),
        "operation outside scheduled order",
    )?;
    refused.require(
        "replay-check",
        replay(ar, ao, ap, Step::Fast),
        "operation outside scheduled order",
    )?;
    refused.require(
        "advance-B-mid",
        advance(br, bo, bp, Step::Mid),
        "operation outside scheduled order",
    )?;
    let pair_a = Pair::new(ar, ao)?;
    let pair_b = Pair::new(br, bo)?;
    let a = Prefix::open(c, &pair_a, ap, Operation::Inspect)?;
    let b = Prefix::open(c, &pair_b, bp, Operation::Inspect)?;
    let stale = hash(&a.receipt.prefix(2))?;
    refused.require(
        "stale-for-resume",
        Prefix::open(c, &pair_a, &stale, Operation::Advance(Step::Mid)),
        "missing or extra entry",
    )?;
    refused.require(
        "stale-for-inspect",
        Prefix::open(c, &pair_a, &stale, Operation::Inspect),
        "missing or extra entry",
    )?;
    let intermediate = hash(&b.receipt.prefix(1))?;
    refused.require(
        "intermediate-B",
        Prefix::open(c, &pair_b, &intermediate, Operation::Inspect),
        "incomplete or out-of-plan stop",
    )?;
    refused.require(
        "wrong-candidate",
        fast.same_grounding(&a.windows[2].summary),
        "candidate identity",
    )?;
    refused.require(
        "control-same-stage",
        fast.same_grounding(&b.windows[1].summary),
        "candidate identity",
    )?;
    refused.payloads(&a)?;
    refused.ownership(&a, &b, ar)?;
    refused.inner(c, &a)?;
    if refused.0.len() != 71 {
        return Err("incomplete staged rejection coverage".into());
    }
    Ok(refused.0.into_iter().collect())
}
