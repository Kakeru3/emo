//! A forecast Ticket authorizes neither use of the extra four rows nor
//! consumption of outcomes for training. This grant has both a fixed plan
//! and live, non-clonable progress. Receipts alone cannot construct it.
use super::*;
use crate::resident::cohort::{
    err,
    forecast::{Anchor, Issued},
};
use std::{fs, path::PathBuf};

#[derive(Default, Serialize)]
struct Uses {
    issues: u64,
    issues_consumed: u64,
    updates: u64,
}

impl Uses {
    fn next(&self, tick: u64) -> Result<()> {
        if tick > LAST
            || tick != START + self.issues
            || self.issues != self.issues_consumed
            || self.updates != 0
        {
            return Err("issue order, outstanding pair or reuse".into());
        }
        Ok(())
    }

    fn spend_issue(&mut self, tick: u64) -> Result<()> {
        if self.issues != self.issues_consumed + 1
            || tick != START + self.issues_consumed
            || tick > LAST
        {
            return Err("unissued, late or consumed pair".into());
        }
        self.issues_consumed += 1;
        Ok(())
    }

    fn spend_batch(&mut self, end: u64) -> Result<()> {
        if end != END || self.issues != 12 || self.issues_consumed != 12 || self.updates != 0 {
            return Err("early, partial or reused update".into());
        }
        self.updates += 1;
        Ok(())
    }
}

// Issued holds Archive's exclusive borrow. Pin the two normal files before
// that borrow so that both can be checked again at the consumption boundary.
struct Normal {
    root: PathBuf,
    name: String,
}

impl Normal {
    fn pin(archive: &Archive, binding: &Value) -> Result<Self> {
        archive.require_latest(binding)?;
        let root = archive.root().to_owned();
        let n = fs::read_dir(root.join("records"))
            .map_err(err)?
            .take(1501)
            .try_fold(0usize, |n, entry| entry.map(|_| n + 1).map_err(err))?;
        if !(1..=1500).contains(&n) {
            return Err("normal archive order".into());
        }
        Ok(Self {
            root,
            name: format!("{:06}-normal.json", n - 1),
        })
    }

    fn verify(&self, binding: &Value) -> Result<()> {
        for (dir, key) in [("records", "body"), ("receipts", "receipt")] {
            let folder = self.root.join(dir);
            let path = folder.join(&self.name);
            let raw = super::super::storage::archived(&path)?;
            if binding[key] != sha(&raw) {
                return Err("normal file changed before branch".into());
            }
        }
        Ok(())
    }
}

fn policy(identity: &Value, h0: &str, receipt: &str) -> Value {
    json!({
        "version":"emo.c040.cohort.action.grant.v1","source":identity,
        "role":"direct","initial":h0,"initial_receipt":receipt,
        "issue_at":[START,LAST],"requests":ORDER,"force":[1],"ordinary":[2,10],
        "keep":"issued features and deltas, observed nutrition and fatigue at t and t+10",
        "fit":"after 1212, consumed replay at 1197, independent checks and all receipts",
        "pairs":12,"batches":1,"updates":1,"resume":false
    })
}

fn authorize(
    direct: bool,
    expected: &Value,
    actual: &[u8],
    receipt: &str,
    held: &str,
) -> Result<()> {
    if !direct || receipt.is_empty() || receipt != held || encode(expected)? != actual {
        return Err("wrong direct grant, plan or receipt".into());
    }
    Ok(())
}

pub(super) struct Origin<'a> {
    pub(super) current: &'a Sample,
    pub(super) trace: &'a Value,
    pub(super) record: &'a Value,
    pub(super) parent: &'a Pair,
    pub(super) reading: &'a Reading,
}

impl Origin<'_> {
    fn message(&self, scope: &Value, index: u64) -> Result<Value> {
        let t = self.current.tick;
        forecast::validate(self.parent, ORDER)?;
        if !(START..=LAST).contains(&t)
            || t != START + index
            || self.parent.tick != t
            || self.reading.tick != t
            || self.trace["input"]["tick"] != t
            || self.trace["forward"]["tick"] != t
            || self.trace["input"]["chain"] != self.current.chain
            || self.trace["input"]["observation"] != json!(self.current.obs)
            || self.record["content"] != hash(self.trace)?
        {
            return Err("misbound current observation, input or tick".into());
        }
        let source = &scope["source"];
        Ok(json!({
            "tick":t,"registry":source["registry"],"entry":source["read"],"role":Purpose::Forecast,
            "normal":self.trace["normal"],"weights":source["model"],"chain":self.current.chain,
            "record":self.record,"scope":scope,"ordinal":index,
            "observed_action":self.current.obs.action,"observed_body":body(&self.current.obs),
            "training_action":"t observed, ordinary continuation","request":"t+1 only, then nine ordinary steps",
            "forecast_at":t,"request_at":t+1,"end":t+10,"order":ORDER,
            "parent":hash(self.parent)?,"h0":self.reading
        }))
    }
}

fn branches(current: &Sample, outcome: &Outcome) -> Result<[Body; 2]> {
    if outcome.tick != current.tick || !(START..=LAST).contains(&outcome.tick) {
        return Err("branch origin tick".into());
    }
    let mut endpoints = [[None; 2]; 2];
    for (i, (rows, request)) in outcome.branches.iter().zip(ORDER).enumerate() {
        if rows.len() != 10 || rows[0].obs.action != request {
            return Err("incomplete or swapped requested path".into());
        }
        let mut chain = hash(&(GENERATION, &current.chain, current.tick, request))?;
        for (offset, sample) in rows.iter().enumerate() {
            if sample.tick != current.tick + offset as u64 + 1 {
                return Err("branch observation time".into());
            }
            chain = hash(&(GENERATION, &chain, sample.tick, &sample.obs, &sample.facts))?;
            if chain != sample.chain {
                return Err("branch observation origin".into());
            }
        }
        endpoints[i] = body(&rows[9].obs);
    }
    Ok(endpoints)
}

fn issue_bytes(issued: &Value, origin: &Value, parent: &Pair) -> Result<Vec<u8>> {
    if issued["content"] != hash(&json!({"origin":origin,"forecasts":parent}))? {
        return Err("unbound issue content".into());
    }
    encode(&json!({"issued":issued,"origin":origin,"forecasts":parent}))
}

fn result_record(
    issued: &Value,
    receipt: &str,
    origin: &Origin<'_>,
    outcome: &Outcome,
    endpoints: [Body; 2],
) -> Value {
    json!({"issued":issued,"receipt":receipt,"normal":origin.trace["normal"],"pair":outcome,
        "both_axes_and_distinct":forecast::contrast(outcome,origin.current),
        "endpoint":endpoints,"experience_credit":0,
        "interpretation":"requested once; includes later policy, prior operations, missing observations and clamps"})
}

fn result_bytes(binding: &Value, payload: &Value) -> Result<Vec<u8>> {
    if binding["content"] != hash(payload)? {
        return Err("unbound result content".into());
    }
    encode(&json!({"outcome":binding,"record":payload}))
}

struct Link {
    normal: Value,
    issued: Value,
    issue_receipt: String,
    outcome: Value,
    result_receipt: String,
}

struct Sealed<'a> {
    issued: Issued<'a>,
    receipt: String,
    normal: Normal,
}

// Check the content supplied at issuance against the *current* authority
// and retained input. Do this before handing anything to the simulator.
impl Sealed<'_> {
    fn acquire(
        self,
        grant: &mut Grant<'_>,
        origin: &Origin<'_>,
        cursor: &mut Cursor,
        journal: &Journal,
    ) -> Result<(Outcome, Value, String)> {
        journal.check()?;
        grant.check(journal)?;
        grant.parent.check(journal)?;
        let tick = cursor.tick();
        let label = format!("issue-{tick}");
        let expected = origin.message(&grant.scope, grant.uses.issues_consumed)?;
        let binding = self.issued.reference.binding();
        let raw = issue_bytes(&binding, &expected, origin.parent)?;
        if self.issued.origin != expected
            || &self.issued.pair != origin.parent
            || journal.receipt(&label)? != self.receipt
            || journal.get(&label)? != raw
        {
            return Err("unreceipted, altered or stale issue".into());
        }
        self.normal.verify(origin.record)?;
        observe::unchanged(&origin.trace["normal"], &cursor.state()?)?;
        cursor.eligible()?;
        grant.uses.spend_issue(tick)?;
        journal.guard()?;
        let outcome = cursor.consume(self.issued)?;
        if cursor.eligible().is_ok() {
            return Err("branch grant reusable".into());
        }
        observe::unchanged(&origin.trace["normal"], &cursor.state()?)?;
        Ok((outcome, binding, self.receipt))
    }
}

pub(super) struct Grant<'a> {
    parent: &'a Parent<'a>,
    h0: &'a Head,
    scope: Value,
    uses: Uses,
    links: Vec<Link>,
}

impl<'a> Grant<'a> {
    pub(super) fn new(parent: &'a Parent<'a>, h0: &'a Head, journal: &mut Journal) -> Result<Self> {
        if !journal.is_direct() {
            return Err("read-only role".into());
        }
        let snapshot = h0.snapshot(&parent.identity, None)?;
        if journal.get("h0")? != snapshot {
            return Err("unconfirmed initial head".into());
        }
        let initial = journal.receipt("h0")?.to_owned();
        let proposal = policy(&parent.identity, &sha(&snapshot), &initial);
        let receipt = journal.put("permit", &encode(&proposal)?)?;
        let scope = json!({"source":parent.identity,"h0":initial,"policy":hash(&proposal)?,"permit":receipt});
        let grant = Self {
            parent,
            h0,
            scope,
            uses: Uses::default(),
            links: Vec::new(),
        };
        grant.check(journal)?;
        Ok(grant)
    }

    fn check(&self, journal: &Journal) -> Result<()> {
        journal.guard()?;
        let snapshot = self.h0.snapshot(&self.parent.identity, None)?;
        let initial = journal.receipt("h0")?;
        let expected = policy(&self.parent.identity, &sha(&snapshot), initial);
        if journal.get("h0")? != snapshot
            || self.scope["h0"] != initial
            || self.scope["source"] != self.parent.identity
            || self.scope["policy"] != hash(&expected)?
        {
            return Err("wrong parent or head for grant".into());
        }
        authorize(
            journal.is_direct(),
            &expected,
            &journal.get("permit")?,
            journal.receipt("permit")?,
            self.scope["permit"].as_str().ok_or("no grant")?,
        )
    }

    pub(super) fn acquire(
        &mut self,
        origin: Origin<'_>,
        cursor: &mut Cursor,
        archive: &mut Archive,
        journal: &mut Journal,
    ) -> Result<(Outcome, Option<Anchor>)> {
        self.check(journal)?;
        let tick = cursor.tick();
        self.uses.next(tick)?;
        cursor.eligible()?;
        let message = origin.message(&self.scope, self.uses.issues)?;
        let normal = Normal::pin(archive, origin.record)?;
        let issued = Issued::fixed(archive, message, origin.parent.clone())?;
        self.uses.issues += 1;
        let raw = issue_bytes(&issued.reference.binding(), &issued.origin, &issued.pair)?;
        let receipt = journal.put(&format!("issue-{tick}"), &raw)?;
        let sealed = Sealed {
            issued,
            receipt,
            normal,
        };
        let (outcome, issued, issue_receipt) = sealed.acquire(self, &origin, cursor, journal)?;
        let endpoints = branches(origin.current, &outcome)?;
        let payload = result_record(&issued, &issue_receipt, &origin, &outcome, endpoints);
        let binding = archive.record("outcome", payload.clone())?.binding();
        let result_receipt = journal.put(
            &format!("result-{tick}"),
            &result_bytes(&binding, &payload)?,
        )?;
        let anchor = if tick == 1197 {
            let (bytes, pin) = cursor.save_forecast()?;
            let raw: Value = decode(&bytes)?;
            let consumed = issued["body"].as_str().ok_or("issued body pin")?;
            if raw["consumed"] != json!([tick, consumed]) {
                return Err("wrong consumed issue digest".into());
            }
            let payload = json!({"issued":issued,"cursor":raw,"sha256":pin,"reissue_refused":true});
            let reference = archive.record("anchor", payload.clone())?;
            reference.verify(&payload)?;
            let record = encode(
                &json!({"archive":reference.binding(),"anchor":payload,"result":result_receipt}),
            )?;
            journal.put("anchor", &record)?;
            if journal.get("anchor")? != record {
                return Err("unconfirmed replay anchor".into());
            }
            Some(Anchor {
                bytes,
                pin,
                issued: consumed.to_owned(),
            })
        } else {
            None
        };
        self.links.push(Link {
            normal: origin.record.clone(),
            issued,
            issue_receipt,
            outcome: binding,
            result_receipt,
        });
        Ok((outcome, anchor))
    }

    // The retained reading is the batch input. External records only
    // confirm its provenance. No tensors, features or targets are loaded.
    fn certify<'b>(
        &self,
        recorded: &'b observe::Recorded,
        journal: &Journal,
    ) -> Result<Vec<head::Example<'b>>> {
        let w = &recorded.walk;
        if self.links.len() != 12
            || recorded.before.len() != 12
            || w.pairs.len() != 12
            || w.outcomes.len() != 12
            || w.inputs.len() != END as usize
            || w.original.len() != END as usize
        {
            return Err("missing or extra input, issued pair or result".into());
        }
        let mut examples = Vec::new();
        for (i, link) in self.links.iter().enumerate() {
            let tick = START + i as u64;
            let offset = tick as usize - 1;
            let current = &w.inputs[offset].sample;
            let trace: Value = decode(&w.original[offset])?;
            let reading = &recorded.before[i];
            let origin = Origin {
                current,
                trace: &trace,
                record: &link.normal,
                parent: &w.pairs[i],
                reading,
            };
            let expected = origin.message(&self.scope, i as u64)?;
            let issue = format!("issue-{tick}");
            let result = format!("result-{tick}");
            let outcome = &w.outcomes[i];
            let endpoints = branches(current, outcome)?;
            let actual = result_record(
                &link.issued,
                &link.issue_receipt,
                &origin,
                outcome,
                endpoints,
            );
            if journal.receipt(&issue)? != link.issue_receipt
                || journal.get(&issue)? != issue_bytes(&link.issued, &expected, origin.parent)?
                || journal.receipt(&result)? != link.result_receipt
                || journal.get(&result)? != result_bytes(&link.outcome, &actual)?
            {
                return Err("batch does not match issued pair and acquired result".into());
            }
            examples.push(head::Example {
                current: body(&current.obs),
                reading,
                endpoints,
            });
        }
        Ok(examples)
    }

    pub(super) fn learn(
        mut self,
        recorded: &observe::Recorded,
        archive: &Archive,
        journal: &Journal,
        verification: &[u8],
        receipt: &str,
    ) -> Result<(Stats, Head, Value)> {
        self.check(journal)?;
        self.parent.check(journal)?;
        let examples = self.certify(recorded, journal)?;
        archive.check()?;
        journal.check()?;
        if journal.get("checked")? != verification || journal.receipt("checked")? != receipt {
            return Err("incomplete forecast checks".into());
        }
        self.uses.spend_batch(recorded.end)?;
        journal.guard()?;
        let stats = Stats::collect(examples)?;
        if stats.n != 46 || stats.valid != SUPPORT || stats.mean.is_none() {
            return Err("different support from registered batch".into());
        }
        let trained = self.h0.candidate(&stats)?;
        count(|usage| usage.gradient_steps += 1);
        trained.check(1)?;
        Ok((stats, trained, json!(self.uses)))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{pair, sample};
    use super::*;
    use emo_training_data::Action;

    fn result(current: &Sample) -> Outcome {
        let branches = ORDER.map(|action| {
            let mut chain = hash(&(GENERATION, &current.chain, current.tick, action)).unwrap();
            (1..=10)
                .map(|i| {
                    let mut s = sample(current.tick + i);
                    if i == 1 {
                        s.obs.action = action;
                        s.obs.receipt = (action == Action::Eat).then_some(false);
                    }
                    chain = hash(&(GENERATION, &chain, s.tick, &s.obs, &s.facts)).unwrap();
                    s.chain.clone_from(&chain);
                    s
                })
                .collect()
        });
        Outcome {
            tick: current.tick,
            branches,
        }
    }

    #[test]
    fn branch_uses_are_distinct_from_single_update_authority() {
        let mut uses = Uses::default();
        assert!(uses.spend_issue(START).is_err());
        assert!(uses.next(START - 1).is_err());
        assert!(uses.next(START + 1).is_err());
        assert!(uses.spend_batch(END).is_err());
        for tick in START..=LAST {
            uses.next(tick).unwrap();
            uses.issues += 1;
            assert!(uses.next(tick + 1).is_err());
            assert!(uses.spend_issue(tick + 1).is_err());
            uses.spend_issue(tick).unwrap();
            assert!(uses.spend_issue(tick).is_err());
            assert!(uses.next(tick).is_err());
            assert!(uses.spend_batch(tick).is_err());
        }
        assert!(uses.next(LAST + 1).is_err());
        assert!(uses.spend_batch(END - 1).is_err());
        assert!(uses.spend_batch(END + 1).is_err());
        uses.spend_batch(END).unwrap();
        assert!(uses.spend_batch(END).is_err());
        assert_eq!(uses.updates, 1);
        assert_eq!(uses.issues_consumed, 12);
    }

    #[test]
    fn plan_needs_this_run_current_parent_and_external_receipt() {
        let id = json!({"generation":GENERATION,"registration":"plan","run":"first",
            "model":"w","parent":"trained","input":"slots","registry":"manifest","read":"long-5"});
        let proposal = policy(&id, "h0", "confirmed");
        let raw = encode(&proposal).unwrap();
        let receipt = sha(b"dedicated receipt");
        authorize(true, &proposal, &raw, &receipt, &receipt).unwrap();
        assert!(authorize(false, &proposal, &raw, &receipt, &receipt).is_err());
        assert!(authorize(true, &proposal, &raw, "", "").is_err());
        assert!(authorize(true, &proposal, &raw, "previous", &receipt).is_err());
        assert!(authorize(true, &proposal, b"", &receipt, &receipt).is_err());
        for field in [
            "generation",
            "registration",
            "run",
            "parent",
            "input",
            "registry",
            "read",
        ] {
            let mut wrong = id.clone();
            wrong[field] = json!("other");
            let altered = encode(&policy(&wrong, "h0", "confirmed")).unwrap();
            assert!(authorize(true, &proposal, &altered, &receipt, &receipt).is_err());
        }
        for (field, value) in [
            ("initial", json!("h1")),
            ("role", json!("replay")),
            ("issue_at", json!([1190, 1201])),
            ("requests", json!([Action::Rest, Action::Eat])),
            ("updates", json!(2)),
            ("force", json!([2])),
            ("initial_receipt", json!("old")),
        ] {
            let mut altered = proposal.clone();
            altered[field] = value;
            let replacement = encode(&altered).unwrap();
            assert!(authorize(true, &proposal, &replacement, &receipt, &receipt).is_err());
        }
    }

    #[test]
    fn normal_origin_is_reverified_after_issuing() {
        let tmp = tempfile::tempdir().unwrap();
        let mut archive = Archive::new(tmp.path()).unwrap();
        let binding = archive
            .record("normal", json!({"tick":START}))
            .unwrap()
            .binding();
        let pin = Normal::pin(&archive, &binding).unwrap();
        archive.record("issued", json!({"record":binding})).unwrap();
        pin.verify(&binding).unwrap();
        let path = pin.root.join("records").join(&pin.name);
        let mut raw = fs::read(&path).unwrap();
        raw[0] ^= 1;
        fs::write(path, raw).unwrap();
        assert_eq!(
            pin.verify(&binding).unwrap_err(),
            "normal file changed before branch"
        );
        observe::unchanged(&json!("same"), "same").unwrap();
        assert_eq!(
            observe::unchanged(&json!("same"), "altered").unwrap_err(),
            "branch or forecast wrote back to ordinary state"
        );
    }

    #[test]
    fn one_issue_binds_both_parent_and_head_predictions_before_consumption() {
        let current = sample(START);
        let parent = pair();
        let recent = head::Recent {
            current: body(&current.obs),
            age: Some(2),
        };
        let reading = Head::zero().first(&parent, recent).unwrap();
        let trace = json!({"input":{"tick":START,"chain":current.chain,"observation":current.obs},
            "normal":"snapshot","forward":{"tick":START}});
        let record = json!({"content":hash(&trace).unwrap()});
        let origin = Origin {
            current: &current,
            trace: &trace,
            record: &record,
            parent: &parent,
            reading: &reading,
        };
        let scope = json!({"source":{"registry":"this","model":"same","read":"long-5"},
            "h0":"zero","permit":"issued"});
        let message = origin.message(&scope, 0).unwrap();
        let binding =
            json!({"content":hash(&json!({"origin":message,"forecasts":parent})).unwrap()});
        issue_bytes(&binding, &message, &parent).unwrap();
        assert!(origin.message(&scope, 1).is_err());
        for i in 0..5 {
            let mut wrong = parent.clone();
            match i {
                0 => wrong.predictions.reverse(),
                1 => wrong.predictions[0].transition.truncate(2047),
                2 => wrong.predictions[1].values.clear(),
                3 => wrong.predictions[0].request = ORDER[1],
                _ => wrong.tick += 1,
            }
            let altered = Origin {
                parent: &wrong,
                ..origin
            };
            assert!(altered.message(&scope, 0).is_err());
        }
        let mut mismatched = current.clone();
        mismatched.chain = sha(b"other");
        assert!(
            Origin {
                current: &mismatched,
                ..origin
            }
            .message(&scope, 0)
            .is_err()
        );
        let mut corrupted = trace.clone();
        corrupted["input"]["vector"] = json!([1]);
        assert!(
            Origin {
                trace: &corrupted,
                ..origin
            }
            .message(&scope, 0)
            .is_err()
        );
        for case in 0..4 {
            let mut altered = message.clone();
            match case {
                0 => altered["h0"]["phi"][1][16] = json!(1),
                1 => altered["h0"]["values"][0][0] = json!(1),
                2 => altered["scope"]["permit"] = json!("different"),
                _ => altered["end"] = json!(START + 11),
            }
            assert_eq!(
                issue_bytes(&binding, &altered, &parent).unwrap_err(),
                "unbound issue content"
            );
        }
    }

    #[test]
    fn branch_sequence_rejects_late_incomplete_swapped_or_substituted_observations() {
        let current = sample(START);
        let observed = result(&current);
        branches(&current, &observed).unwrap();
        for reason in 0..8 {
            let mut altered = observed.clone();
            match reason {
                0 => altered.tick += 1,
                1 => altered.branches.reverse(),
                2 => altered.branches[1].truncate(9),
                3 => altered.branches[0][0].tick += 1,
                4 => altered.branches[1][9].obs.nutrition = None,
                5 => altered.branches[0].swap(7, 8),
                6 => altered.branches[0][9] = observed.branches[1][9].clone(),
                _ => altered.branches[1][0].obs.action = Action::Work,
            }
            let expected = match reason {
                0 => "branch origin tick",
                1 | 2 | 7 => "incomplete or swapped requested path",
                3 | 5 => "branch observation time",
                _ => "branch observation origin",
            };
            assert_eq!(branches(&current, &altered).unwrap_err(), expected);
        }
        let mut other = current;
        other.chain = sha(b"other");
        assert_eq!(
            branches(&other, &observed).unwrap_err(),
            "branch observation origin"
        );
    }

    #[test]
    fn refusal_and_unobserved_receipt_leave_valid_axes_in_the_batch() {
        let current = sample(START);
        let observed = result(&current);
        assert_eq!(observed.branches[0][0].obs.receipt, Some(false));
        assert_eq!(observed.branches[1][0].obs.receipt, None);
        let endpoints = branches(&current, &observed).unwrap();
        let current = body(&current.obs);
        let first = Head::zero()
            .first(&pair(), head::Recent { current, age: None })
            .unwrap();
        let s = Stats::collect([head::Example {
            current,
            reading: &first,
            endpoints,
        }])
        .unwrap();
        assert_eq!(s.n, 4);
        assert_eq!(s.valid, [1; 4]);
        assert_eq!(s.mean, Some(0));
    }
}
