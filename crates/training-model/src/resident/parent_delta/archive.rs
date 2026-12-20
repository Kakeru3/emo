//! Bind both generations to the supervisor's exact plan and seal. A weight
//! digest alone cannot distinguish equally trained parents from different runs.
use super::{
    Result, bare,
    contract::{HEAD_FORMAT, ORIGINS, TEACHER, UPDATE},
    prefix,
    records::{Fit, Manifest, Pin, Plan},
    sha,
    storage::{self, decode, encode, entries, load, read, save, store},
};
use crate::{
    checkpoint,
    resident::{
        body_delta::{Head, Parent, SavedHead},
        parent_training::{Digests, Receipts},
    },
};
use serde::{Deserialize, Serialize};
use std::path::Path;

const ISSUES: [&str; 4] = [
    "registration.json",
    "window-1.json",
    "window-2.json",
    "seal.json",
];

pub(super) fn retain(caller: &Path, issued: &Receipts) -> Result<()> {
    let stage = issued.windows.len() + usize::from(issued.seal.is_some());
    let name = ISSUES.get(stage).ok_or("bad issue number")?;
    let digest = save(&caller.join(name), issued)?;
    eprintln!("issued {name} {digest} {}", serde_json::json!(issued));
    Ok(())
}

pub(super) fn check_receipts(caller: &Path, sealed: &Receipts) -> Result<()> {
    if sealed.windows.len() != 2 || sealed.seal.is_none() {
        return Err("complete sealed receipts required".into());
    }
    bare(&sealed.registration)?;
    for digest in sealed.windows.iter().chain(&sealed.seal) {
        bare(digest)?;
    }
    for (i, name) in ISSUES.iter().enumerate() {
        let path = caller.join(name);
        if !path.try_exists().map_err(super::err)? {
            return Err(format!("missing issue {name}"));
        }
        let earlier: Receipts = load(&path)?;
        if earlier.registration != sealed.registration
            || earlier.windows != sealed.windows[..i.min(2)]
            || earlier.seal.as_ref() != if i == 3 { sealed.seal.as_ref() } else { None }
        {
            return Err(format!("receipt mismatch {name}"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Issued {
    pub receipts: Receipts,
    pub heads: [Pin; 2],
}

impl Issued {
    pub(super) fn verify(&self, caller: &Path) -> Result<()> {
        check_receipts(caller, &self.receipts)?;
        for (i, pin) in self.heads.iter().enumerate() {
            bare(&pin.body)?;
            bare(&pin.manifest)?;
            if load::<Pin>(&caller.join(format!("h{i}.json")))? != *pin {
                return Err("external head pin".into());
            }
        }
        entries(
            caller,
            &[
                "plan.json",
                "plan.sha256",
                ISSUES[0],
                ISSUES[1],
                ISSUES[2],
                ISSUES[3],
                "h0.json",
                "h1.json",
            ],
        )
    }
}

impl Fit {
    pub(super) fn check(&self) -> Result<()> {
        if self.last_tick != UPDATE || self.teacher != TEACHER || self.points.len() != 20 {
            return Err("teacher origin or availability".into());
        }
        let mut names = std::collections::BTreeSet::new();
        for digest in &self.points {
            if !names.insert(bare(digest)?) {
                return Err("duplicate observed point".into());
            }
        }
        if !self.updated
            || !(4..=80).contains(&self.valid)
            || self.rows.iter().any(|r| {
                !r.updated
                    || r.clock != 1
                    || !(1..=20).contains(&r.valid)
                    || r.missing_current > 20 - r.valid
                    || r.missing_endpoint > 20 - r.valid
                    || r.missing_current + r.missing_endpoint < 20 - r.valid
            })
            || self.valid != self.rows.iter().map(|r| r.valid).sum::<usize>()
        {
            return Err("row counts or clocks".into());
        }
        let sum = u64::from_str_radix(&self.loss_sum, 16).map_err(super::err)?;
        let loss = f64::from_bits(sum);
        if !loss.is_finite()
            || loss < 0.
            || format!("{sum:016x}") != self.loss_sum
            || format!("{:016x}", (loss / self.valid as f64).to_bits()) != self.loss_mean
        {
            return Err("loss record".into());
        }
        Ok(())
    }
}

/// The caller supplies trusted values. No model, plan, parent identity, or
/// generation selector is inferred from a head's own manifest.
pub(super) struct Binding<'a> {
    pub plan: &'a Plan,
    pub receipts: &'a Receipts,
    pub model: &'a Digests,
    pub previous: Option<&'a Pin>,
}

impl Binding<'_> {
    fn generation(&self) -> u8 {
        u8::from(self.previous.is_some())
    }

    fn name(&self) -> String {
        format!("h{}", self.generation())
    }

    fn manifest(&self, saved: &SavedHead, fit: Option<Fit>) -> Result<Manifest> {
        let p = &self.plan.parent;
        let m = Manifest {
            format: HEAD_FORMAT.into(),
            purpose: p.purpose.clone(),
            qualification: p.qualification.clone(),
            experience_credit: p.experience_credit,
            live: p.live,
            research: p.research,
            evaluation: p.evaluation,
            run_id: p.run_id.clone(),
            plan: self.plan.digest()?,
            receipts: self.receipts.clone(),
            final_model: self.model.clone(),
            spec: self.plan.spec,
            origins: ORIGINS,
            generation: self.generation(),
            previous: self.previous.map(|pin| pin.manifest.clone()),
            fit,
            body: prefix(&saved.sha256)?,
            length: saved.bytes.len(),
        };
        self.verify_metadata(&m)?;
        Ok(m)
    }

    fn verify_metadata(&self, m: &Manifest) -> Result<()> {
        if m.format != HEAD_FORMAT
            || m.purpose != "software_verification"
            || m.qualification != "NOT_QUALIFIED"
            || m.experience_credit != 0
            || m.live
            || m.research
            || m.evaluation
        {
            return Err("head authority".into());
        }
        if m.plan != self.plan.digest()? || m.spec != self.plan.spec || m.origins != ORIGINS {
            return Err("head plan".into());
        }
        if m.run_id != self.plan.parent.run_id {
            return Err("head run".into());
        }
        if &m.receipts != self.receipts || &m.final_model != self.model {
            return Err("head parent".into());
        }
        if m.generation != self.generation() || m.fit.is_some() != self.previous.is_some() {
            return Err("head generation".into());
        }
        if m.previous.as_ref() != self.previous.map(|pin| &pin.manifest) {
            return Err("head predecessor".into());
        }
        if let Some(fit) = &m.fit {
            fit.check()?;
        }
        Ok(())
    }

    pub(super) fn publish(
        &self,
        root: &Path,
        parent: &Parent,
        head: &Head,
        fit: Option<Fit>,
    ) -> Result<Pin> {
        check_receipts(&root.join("caller"), self.receipts)?;
        let saved = head.save()?;
        let m = self.manifest(&saved, fit)?;
        let raw = encode(&m)?;
        let pin = Pin {
            body: m.body.clone(),
            manifest: sha(&raw),
        };
        let dir = root.join(self.name());
        checkpoint::publish(&dir, |stage| {
            store(&stage.join("manifest.json"), &raw)?;
            store(&stage.join("head.bin"), &saved.bytes)?;
            self.load_from(stage, parent, &pin)?;
            Ok(())
        })?;
        let name = format!("{}.json", self.name());
        save(&root.join("caller").join(&name), &pin)?;
        eprintln!("issued {name} {}", serde_json::json!(pin));
        Ok(pin)
    }

    pub(super) fn load_from(&self, dir: &Path, parent: &Parent, pin: &Pin) -> Result<Head> {
        entries(dir, &["manifest.json", "head.bin"])?;
        self.restore(
            parent,
            pin,
            &read(&dir.join("manifest.json"))?,
            &read(&dir.join("head.bin"))?,
        )
    }

    pub(super) fn restore(
        &self,
        parent: &Parent,
        pin: &Pin,
        raw: &[u8],
        bytes: &[u8],
    ) -> Result<Head> {
        if raw.len() > storage::LIMIT || bytes.len() > storage::LIMIT {
            return Err("record size".into());
        }
        if pin.manifest != sha(raw) {
            return Err("manifest SHA".into());
        }
        let manifest: Manifest = decode(raw)?;
        self.verify_metadata(&manifest)?;
        if pin.body != sha(bytes) || pin.body != manifest.body || manifest.length != bytes.len() {
            return Err("head bytes".into());
        }
        if prefix(parent.weights_sha256())? != self.model.weights {
            return Err("parent identity".into());
        }
        let header_hash = bare(&pin.body)?;
        let head = Head::restore(parent, bytes, header_hash)?;
        let again = head.save()?;
        if again.bytes != bytes || again.sha256 != header_hash {
            return Err("head round trip".into());
        }
        inspect_rows(&again.bytes, self.generation())?;
        Ok(head)
    }
}

// Called on actual Head::save bytes, also after restoration.
pub(super) fn inspect_rows(bytes: &[u8], generation: u8) -> Result<[u64; 4]> {
    const WIDTH_BYTES: usize = 2064 * 4;
    const ROW: usize = 14 + 3 * WIDTH_BYTES;
    let mut changed = false;
    let mut clocks = [0; 4];
    let start = bytes.len().checked_sub(4 * ROW).ok_or("truncated head")?;
    for (clock, row) in clocks.iter_mut().zip(bytes[start..].as_chunks::<ROW>().0) {
        *clock = u64::from_le_bytes(row[6..14].try_into().map_err(super::err)?);
        if *clock != u64::from(generation) {
            return Err("head clock".into());
        }
        changed |= row[14..14 + WIDTH_BYTES]
            .as_chunks::<4>()
            .0
            .iter()
            .any(|v| f32::from_le_bytes(*v) != 0.);
    }
    if changed != (generation == 1) {
        return Err("head coefficient update".into());
    }
    Ok(clocks)
}
