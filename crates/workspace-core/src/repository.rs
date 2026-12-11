use crate::{
    FORMAT, Frame, Profile, Result, advance, hash,
    source::{Calibration, HorizonSample, load, sample},
};
use persistence::{Commit, Scope, Store, digest};
use reference_run::Run;
use serde_json::{Value, json};
pub struct Repository {
    source: Run,
    store: Store,
}
impl Repository {
    pub fn connect(url: &str) -> Result<Self> {
        Ok(Self {
            source: Run::connect(url)?,
            store: Store::connect(url)?,
        })
    }
    pub fn sample(&mut self, s: Scope, first: u64) -> Result<HorizonSample> {
        let end = first.checked_add(2).ok_or("sample cursor overflow")?;
        let mut records = vec![];
        for i in first..=end {
            records.push(load(&mut self.source, s, i)?);
        }
        sample(&records)
    }
    fn calibration(&mut self, c: Option<&Calibration>) -> Result<()> {
        if let Some(c) = c {
            c.validate()?;
            for s in [&c.fit, &c.heldout] {
                if &self.sample(
                    Scope {
                        agent_id: &s.agent,
                        branch_id: &s.branch,
                    },
                    s.first_revision,
                )? != s
                {
                    return Err("calibration differs from verified immutable source".into());
                }
            }
        }
        Ok(())
    }
    fn destination(s: Scope, p: Profile, cal: Option<&Calibration>) -> Result<String> {
        let id = format!("ws.{}", hash(&(FORMAT, s.agent_id, s.branch_id, p, cal))?);
        if id == s.branch_id {
            return Err("source and derived scope must differ".into());
        }
        Ok(id)
    }
    fn read(&mut self, s: Scope, rev: Option<i64>) -> Result<Option<Frame>> {
        let Some(f) = self.store.frame(s, rev)? else {
            return Ok(None);
        };
        let frame: Frame = serde_json::from_slice(&f.state)?;
        if frame.format != FORMAT
            || frame.source.revision != u64::try_from(f.revision)?
            || !f.inputs.is_empty()
            || !f.message_ids.is_empty()
        {
            return Err("derived frame metadata mismatch".into());
        }
        for (k, v) in &frame.blobs {
            if &hash(v)? != k {
                return Err("invalid workspace content digest".into());
            }
        }
        Ok(Some(frame))
    }
    pub fn derive(
        &mut self,
        s: Scope,
        profile: Profile,
        cal: Option<Calibration>,
        end: u64,
    ) -> Result<Value> {
        if end == 0 || end > i64::MAX as u64 {
            return Err("invalid end revision".into());
        }
        self.calibration(cal.as_ref())?;
        let dest = Self::destination(s, profile, cal.as_ref())?;
        let scope = Scope {
            agent_id: s.agent_id,
            branch_id: &dest,
        };
        // Confirm the complete requested source revision exists before claiming the derived scope.
        load(&mut self.source, s, end)?;
        let head = self.store.frame(scope, None)?;
        // Recreate the causal prefix before a new writer epoch or commit. The
        // database digest authenticates bytes, not the recurrence that made them.
        let mut prior = if let Some(head) = head {
            let last = u64::try_from(head.revision)?;
            let frame = self.checked_prefix(s, scope, profile, cal.as_ref(), last)?;
            if end == last {
                return Self::inspection(&dest, &frame);
            }
            if end < last {
                let wanted = self
                    .read(scope, Some(i64::try_from(end)?))?
                    .ok_or("missing derived revision")?;
                return Self::inspection(&dest, &wanted);
            }
            Some(frame)
        } else {
            None
        };
        let writer = self.store.acquire(scope)?;
        let first = prior.as_ref().map_or(1, |f| f.source.revision + 1);
        for rev in first..=end {
            let f = advance(
                prior.as_ref(),
                load(&mut self.source, s, rev)?,
                profile,
                cal.clone(),
            )?;
            let bytes = serde_json::to_vec(&f)?;
            self.store.commit(
                writer,
                Commit {
                    id: &format!("workspace.{rev}"),
                    expected_revision: i64::try_from(rev - 1)?,
                    state: &bytes,
                    digest: digest(&bytes),
                    inputs: &[],
                    messages: &[],
                },
            )?;
            prior = Some(f);
        }
        Self::inspection(&dest, &prior.ok_or("no derived frames")?)
    }
    pub fn inspect(
        &mut self,
        s: Scope,
        profile: Profile,
        cal: Option<Calibration>,
        rev: u64,
    ) -> Result<Value> {
        let dest = Self::destination(s, profile, cal.as_ref())?;
        self.calibration(cal.as_ref())?;
        let f = self.checked_prefix(
            s,
            Scope {
                agent_id: s.agent_id,
                branch_id: &dest,
            },
            profile,
            cal.as_ref(),
            rev,
        )?;
        Self::inspection(&dest, &f)
    }
    fn inspection(dest: &str, f: &Frame) -> Result<Value> {
        Ok(json!({"derived_branch":dest,"frame_digest":hash(f)?,"frame":f}))
    }
    /// The projection is tagged with the actual stored derived state's writer epoch.
    pub fn report(
        &mut self,
        s: Scope,
        profile: Profile,
        cal: Option<Calibration>,
        rev: u64,
    ) -> Result<Value> {
        self.calibration(cal.as_ref())?;
        let dest = Self::destination(s, profile, cal.as_ref())?;
        let scope = Scope {
            agent_id: s.agent_id,
            branch_id: &dest,
        };
        let frame = self.checked_prefix(s, scope, profile, cal.as_ref(), rev)?;
        let stored = self
            .store
            .frame(scope, Some(i64::try_from(rev)?))?
            .ok_or("missing report source")?;
        crate::report::project(&frame, &dest, u64::try_from(stored.writer_epoch)?)
    }
    /// Replay the complete committed prefix first, then project its immutable
    /// settled frames. The consumer never needs to derive or write a frame.
    pub fn settled_reports(
        &mut self,
        s: Scope,
        profile: Profile,
        end: u64,
        mut consume: impl FnMut(&Frame, Value) -> Result<()>,
    ) -> Result<()> {
        self.verify(s, profile, None, end)?;
        let dest = Self::destination(s, profile, None)?;
        let scope = Scope {
            agent_id: s.agent_id,
            branch_id: &dest,
        };
        for revision in 1..=end {
            let stored = self
                .store
                .frame(scope, Some(i64::try_from(revision)?))?
                .ok_or("missing verified frame")?;
            let frame: Frame = serde_json::from_slice(&stored.state)?;
            if frame.source.phase == "settled" {
                let view = crate::report::project_settled_action(
                    &frame,
                    &dest,
                    u64::try_from(stored.writer_epoch)?,
                )?;
                consume(&frame, view)?;
            }
        }
        Ok(())
    }
    pub fn verify(
        &mut self,
        s: Scope,
        profile: Profile,
        cal: Option<Calibration>,
        end: u64,
    ) -> Result<Value> {
        if end == 0 {
            return Err("invalid end revision".into());
        }
        self.calibration(cal.as_ref())?;
        let dest = Self::destination(s, profile, cal.as_ref())?;
        let scope = Scope {
            agent_id: s.agent_id,
            branch_id: &dest,
        };
        let frame = self.checked_prefix(s, scope, profile, cal.as_ref(), end)?;
        Ok(
            json!({"matches":true,"derived_branch":dest,"verified_revisions":end,"final_digest":hash(&frame)?}),
        )
    }
    fn checked_prefix(
        &mut self,
        s: Scope,
        scope: Scope,
        profile: Profile,
        cal: Option<&Calibration>,
        end: u64,
    ) -> Result<Frame> {
        if end == 0 || end > i64::MAX as u64 {
            return Err("invalid derived revision".into());
        }
        let mut previous = None;
        for rev in 1..=end {
            let rebuilt = advance(
                previous.as_ref(),
                load(&mut self.source, s, rev)?,
                profile,
                cal.cloned(),
            )?;
            let stored = self
                .read(scope, Some(i64::try_from(rev)?))?
                .ok_or("missing derived revision")?;
            if hash(&rebuilt)? != hash(&stored)? {
                return Err(format!("replay mismatch at revision {rev}").into());
            }
            previous = Some(rebuilt);
        }
        previous.ok_or_else(|| "no derived frame".into())
    }
}
