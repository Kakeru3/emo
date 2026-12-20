//! The chain is carried in memory across each dispatch. The new writer
//! inherits only authenticated expectations and a fixed turn. Every append
//! is also checked against that turn's actual thread-local counters.
use super::*;
use plan::Session;
use storage::{exact, store};

pub(super) fn schedule(role: Role) -> Vec<String> {
    let mut labels = Vec::new();
    match role {
        Role::Direct => {
            labels.extend(
                [
                    "direct-open",
                    "phase-fit",
                    "phase-teacher",
                    "parent",
                    "parent-id",
                    "h0",
                    "permit",
                ]
                .map(String::from),
            );
            for t in 1191..=1202 {
                labels.push(format!("issue-{t}"));
                labels.push(format!("result-{t}"));
                if t == 1197 {
                    labels.push("anchor".into());
                }
            }
            labels.extend(
                [
                    "phase-observed",
                    "phase-replay",
                    "checked",
                    "phase-update",
                    "update",
                    "h1",
                    "direct-comparison",
                    "direct-close",
                ]
                .map(String::from),
            );
        }
        Role::Restore => {
            labels.extend(["restore-open", "restore-comparison", "restore-close"].map(String::from))
        }
        Role::Supervisor => labels.extend(
            [
                "registration",
                "direct-intent",
                "direct-exit",
                "restore-intent",
                "restore-exit",
                "complete",
            ]
            .map(String::from),
        ),
    }
    labels
}

fn sequence() -> Vec<(Role, String)> {
    let mut result = Vec::new();
    for name in schedule(Role::Supervisor) {
        let next = match name.as_str() {
            "direct-intent" => Some(Role::Direct),
            "restore-intent" => Some(Role::Restore),
            _ => None,
        };
        result.push((Role::Supervisor, name));
        if let Some(role) = next {
            result.extend(schedule(role).into_iter().map(|label| (role, label)));
        }
    }
    result
}

pub(super) fn restore_usage() -> Usage {
    Usage {
        initialized: 1,
        steps: 1212,
        observed: 1212,
        projected: 1212,
        ..Usage::default()
    }
}
fn fit() -> Usage {
    Usage {
        initialized: 6,
        steps: 43560,
        labeled: 200,
        projected: 200,
        lookahead: 5,
        gradient_steps: 1,
        ..Usage::default()
    }
}
fn teacher() -> Usage {
    Usage {
        initialized: 7,
        steps: 79760,
        observed: 36200,
        ..fit()
    }
}
fn observed(t: u64, n: u64, consumed: u64) -> Usage {
    Usage {
        initialized: 8,
        steps: 79760 + t + 20 * consumed,
        observed: 36200 + t,
        projected: 200 + t,
        issued: n,
        branches: 2 * consumed,
        branch_reads: 20 * consumed,
        ..teacher()
    }
}
pub(super) fn direct_usage() -> Usage {
    Usage {
        initialized: 10,
        steps: 83621,
        observed: 39821,
        projected: 2624,
        reversed: 5,
        gradient_steps: 2,
        ..observed(1212, 12, 12)
    }
}
pub(super) fn expected(role: Role, label: &str) -> Result<Usage> {
    if role == Role::Supervisor || label.ends_with("-open") {
        return Ok(Usage::default());
    }
    if role == Role::Restore {
        return Ok(restore_usage());
    }
    Ok(match label {
        "phase-fit" => fit(),
        "phase-teacher" | "parent" | "parent-id" | "h0" | "permit" => teacher(),
        "anchor" => observed(1197, 7, 7),
        "phase-observed" => observed(1212, 12, 12),
        "phase-replay" | "checked" => Usage {
            gradient_steps: 1,
            ..direct_usage()
        },
        "phase-update" | "update" | "h1" | "direct-comparison" | "direct-close" => direct_usage(),
        _ => {
            let (event, tick) = label.split_once('-').ok_or("event")?;
            let t = tick.parse::<u64>().map_err(err)?;
            if !(1191..=1202).contains(&t) || !matches!(event, "issue" | "result") {
                return Err("issue schedule".into());
            }
            observed(t, t - 1190, t - 1191 + u64::from(event == "result"))
        }
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    format: String,
    run: String,
    executable: String,
    supervisor: u32,
    role: Role,
    pid: u32,
    order: usize,
    label: String,
    previous: Option<String>,
    pub body: Pin,
    usage: Value,
    at: Clock,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Seal {
    receipt: Receipt,
    pin: Pin,
}

pub(super) struct Journal {
    session: Session,
    role: Role,
    entries: Vec<Seal>,
}

fn limit(label: &str) -> u64 {
    if label == "parent" { 96 * MIB } else { MIB }
}

impl Journal {
    pub fn start(session: Session) -> Self {
        Self {
            session,
            role: Role::Supervisor,
            entries: vec![],
        }
    }
    pub fn inherit(session: Session, role: Role, entries: Vec<Seal>) -> Result<Self> {
        let journal = Self {
            session,
            role,
            entries,
        };
        journal.guard()?;
        journal.check()?;
        journal.expect_next(role, &format!("{}-open", role.key()))?;
        Ok(journal)
    }
    pub fn accept(&mut self, role: Role, pid: u32, entries: Vec<Seal>) -> Result<()> {
        let old = self.entries.len();
        if self.role != Role::Supervisor
            || role == Role::Supervisor
            || !entries.starts_with(&self.entries)
            || entries.len() != old + schedule(role).len()
            || entries[old..]
                .iter()
                .any(|e| e.receipt.role != role || e.receipt.pid != pid)
        {
            return Err("changed prefix or incomplete child journal".into());
        }
        let candidate = Self {
            session: self.session.clone(),
            role: self.role,
            entries,
        };
        candidate.check()?;
        candidate.expect_next(Role::Supervisor, &format!("{}-exit", role.key()))?;
        *self = candidate;
        Ok(())
    }
    pub fn entries(&self) -> &[Seal] {
        &self.entries
    }
    pub fn count(&self, role: Role, label: &str) -> usize {
        self.entries
            .iter()
            .filter(|e| e.receipt.role == role && e.receipt.label == label)
            .count()
    }
    pub fn run(&self) -> &str {
        &self.session.run
    }
    pub fn registration(&self) -> &str {
        self.entries
            .first()
            .map(|s| s.pin.sha256.as_str())
            .unwrap_or_default()
    }
    pub fn is_direct(&self) -> bool {
        self.role == Role::Direct
    }
    pub fn guard(&self) -> Result<()> {
        let pid = std::process::id();
        if self.role == Role::Supervisor && pid != self.session.supervisor
            || self.role != Role::Supervisor
                && (pid == self.session.supervisor || process::ppid()? != self.session.supervisor)
        {
            return Err("journal writer or parent".into());
        }
        if now()?.monotonic_ns >= self.session.deadline()? {
            return Err("session deadline".into());
        }
        Ok(())
    }
    fn expect_next(&self, role: Role, label: &str) -> Result<()> {
        if sequence().get(self.entries.len()) != Some(&(role, label.into())) {
            return Err(format!("out of order or unauthorized {label}"));
        }
        Ok(())
    }
    fn body_path(&self, label: &str) -> PathBuf {
        self.session.root.join("originals").join(label)
    }
    fn receipt_path(&self, label: &str) -> PathBuf {
        self.session
            .root
            .join("receipts")
            .join(format!("{label}.json"))
    }
    fn seal(&self, label: &str) -> Result<&Seal> {
        self.entries
            .iter()
            .find(|s| s.receipt.label == label)
            .ok_or_else(|| format!("missing external receipt {label}"))
    }
    pub fn receipt(&self, label: &str) -> Result<&str> {
        let seal = self.seal(label)?;
        let raw = seal.pin.load(&self.receipt_path(label), MIB)?;
        if decode::<Receipt>(&raw)? != seal.receipt {
            return Err("receipt provenance".into());
        }
        Ok(&seal.pin.sha256)
    }
    fn readable(&self, label: &str) -> bool {
        self.role != Role::Restore
            || matches!(
                label,
                "registration"
                    | "parent"
                    | "parent-id"
                    | "h0"
                    | "h1"
                    | "restore-intent"
                    | "restore-open"
                    | "restore-comparison"
                    | "restore-close"
            )
    }
    pub fn get(&self, label: &str) -> Result<Vec<u8>> {
        self.guard()?;
        if !self.readable(label) {
            return Err("body outside restoration grant".into());
        }
        self.receipt(label)?;
        let pin = &self.seal(label)?.receipt.body;
        let raw = pin.load(&self.body_path(label), limit(label))?;
        if label != "parent" {
            decode::<Value>(&raw)?;
        }
        Ok(raw)
    }
    pub fn value(&self, label: &str) -> Result<Value> {
        decode(&self.get(label)?)
    }
    pub fn record(&mut self, label: &str, value: &Value) -> Result<String> {
        self.put(label, &encode(value)?)
    }
    pub fn phase(&mut self, name: &str) -> Result<()> {
        self.record(
            &format!("phase-{name}"),
            &json!({"phase":name,"cumulative":usage()}),
        )?;
        Ok(())
    }
    pub fn put(&mut self, label: &str, raw: &[u8]) -> Result<String> {
        self.guard()?;
        self.expect_next(self.role, label)?;
        let measured = usage();
        if measured != expected(self.role, label)? {
            return Err(format!("usage at {label} {measured:?}"));
        }
        if raw.is_empty() || raw.len() as u64 > limit(label) {
            return Err("original size".into());
        }
        if label != "parent" {
            decode::<Value>(raw)?;
        }
        let previous = self
            .entries
            .last()
            .map(|s| self.receipt(&s.receipt.label).map(String::from))
            .transpose()?;
        let receipt = Receipt {
            format: FORMAT.into(),
            run: self.session.run.clone(),
            executable: self.session.executable.sha256.clone(),
            supervisor: self.session.supervisor,
            role: self.role,
            pid: std::process::id(),
            order: self.entries.len(),
            label: label.into(),
            previous,
            body: Pin::of(raw),
            usage: json!(measured),
            at: now()?,
        };
        let external = encode(&receipt)?;
        store(&self.body_path(label), raw)?;
        let pin = store(&self.receipt_path(label), &external)?;
        self.entries.push(Seal {
            receipt,
            pin: pin.clone(),
        });
        if self.get(label)? != raw {
            return Err("original readback".into());
        }
        Ok(pin.sha256)
    }
    pub fn check(&self) -> Result<()> {
        self.guard()?;
        let order = sequence();
        if self.entries.is_empty() || self.entries.len() > order.len() {
            return Err("missing or overflowing ledger".into());
        }
        let mut previous = None;
        let mut last = self.session.began.monotonic_ns;
        let mut writers = std::collections::BTreeMap::new();
        let mut clocks = std::collections::BTreeMap::new();
        let end = now()?.monotonic_ns;
        for (i, (seal, (role, label))) in self.entries.iter().zip(order).enumerate() {
            let r = &seal.receipt;
            if r.format != FORMAT
                || r.run != self.session.run
                || r.executable != self.session.executable.sha256
                || r.supervisor != self.session.supervisor
                || r.role != role
                || r.pid == 0
                || (r.pid == r.supervisor) != (role == Role::Supervisor)
                || writers
                    .insert(role.key(), r.pid)
                    .is_some_and(|old| old != r.pid)
                || clocks
                    .insert(r.pid, r.at.cpu_ns)
                    .is_some_and(|old| old > r.at.cpu_ns)
                || r.order != i
                || r.label != label
                || r.previous != previous
                || r.body.length == 0
                || r.body.length > limit(&label)
                || !storage::digest(&r.body.sha256)
                || r.at.monotonic_ns < last
                || r.at.monotonic_ns > end
                || r.at.utc_ns == 0
                || r.usage != json!(expected(role, &label)?)
            {
                return Err(format!("receipt sequence {label}"));
            }
            if self.readable(&label) {
                let raw = self.get(&label)?;
                if let Some(phase) = label.strip_prefix("phase-")
                    && decode::<Value>(&raw)? != json!({"phase":phase,"cumulative":r.usage})
                {
                    return Err("usage marker".into());
                }
            } else {
                self.receipt(&label)?;
            }
            previous = Some(seal.pin.sha256.clone());
            last = r.at.monotonic_ns;
        }
        if writers.contains_key("restore") && writers.get("direct") == writers.get("restore") {
            return Err("same worker PID".into());
        }
        exact(
            &self.session.root.join("originals"),
            self.entries.iter().map(|s| &s.receipt.label),
        )?;
        exact(
            &self.session.root.join("receipts"),
            self.entries
                .iter()
                .map(|s| format!("{}.json", s.receipt.label)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn updating_outer_digests_cannot_reassign_the_issuer_or_chain() {
        let (_dir, s) = super::super::tests::session();
        let mut j = Journal::start(s);
        j.record("registration", &json!({"control":true})).unwrap();
        j.record("direct-intent", &json!({"control":true})).unwrap();
        j.check().unwrap();
        let original = j.entries[1].clone();
        for i in 0..10 {
            let mut forged = original.clone();
            let r = &mut forged.receipt;
            match i {
                0 => r.format = "emo.c040.cohort.train.v1".into(),
                1 => r.run = "b".repeat(32),
                2 => r.role = Role::Direct,
                3 => r.pid += 1,
                4 => r.order = 2,
                5 => r.label = "restore-intent".into(),
                6 => r.previous = Some(sha(b"another run")),
                7 => r.executable = sha(b"other release"),
                8 => r.at.monotonic_ns = 0,
                _ => r.usage["initialized"] = json!(1),
            }
            let raw = encode(r).unwrap();
            forged.pin = Pin::of(&raw);
            fs::write(j.receipt_path("direct-intent"), raw).unwrap();
            j.entries[1] = forged;
            assert_eq!(j.check().unwrap_err(), "receipt sequence direct-intent");
        }
    }

    #[test]
    fn schedule_and_counts_separate_issue_from_branch_and_replay() {
        let direct = schedule(Role::Direct);
        let mut previous = Usage::default();
        for label in &direct {
            let current = expected(Role::Direct, label).unwrap();
            if label.starts_with("issue-") {
                assert_eq!(current.issued, previous.issued + 1);
                assert_eq!(current.branch_reads, previous.branch_reads);
            }
            if label.starts_with("result-") {
                assert_eq!(current.branches, previous.branches + 2);
                assert_eq!(current.branch_reads, previous.branch_reads + 20);
            }
            previous = current;
        }
        assert_eq!(previous, direct_usage());
        assert_eq!(
            (
                previous.issued,
                previous.reversed,
                previous.branches,
                previous.branch_reads
            ),
            (12, 5, 24, 240)
        );
        assert_eq!(previous.gradient_steps, 2);
        let replay = expected(Role::Direct, "phase-replay").unwrap();
        let observed = expected(Role::Direct, "phase-observed").unwrap();
        assert_eq!(replay.steps - observed.steps, 2409);
        assert_eq!(replay.projected - observed.projected, 1212);
        assert_eq!(replay.issued, observed.issued);
        assert_eq!(replay.branches, observed.branches);
        assert_eq!(restore_usage().issued, 0);
        assert_eq!(restore_usage().gradient_steps, 0);
    }

    #[test]
    fn restore_has_no_direct_results_or_teacher_material() {
        let (_dir, s) = super::super::tests::session();
        let j = Journal {
            session: s,
            role: Role::Restore,
            entries: vec![],
        };
        let allowed: Vec<_> = schedule(Role::Direct)
            .into_iter()
            .filter(|name| j.readable(name))
            .collect();
        assert_eq!(allowed, ["parent", "parent-id", "h0", "h1"]);
        assert_eq!(
            j.expect_next(Role::Direct, "parent").unwrap_err(),
            "out of order or unauthorized parent"
        );
    }

    #[test]
    fn overflowing_deadline_refuses_even_the_first_append() {
        let (_dir, mut s) = super::super::tests::session();
        s.began.monotonic_ns = u64::MAX;
        let mut j = Journal::start(s);
        assert_eq!(
            j.record("registration", &json!({})).unwrap_err(),
            "deadline overflow"
        );
        assert!(j.entries().is_empty());
    }
}
