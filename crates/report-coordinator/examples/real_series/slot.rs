//! The first commit of each phase is retained. Later reads have their own
//! process and ACKs. Occupancy belongs to the whole life, release to a version.
use super::*;
use audit::Delivery;
use source::{CANDIDATES, EVENTS, RETIREMENTS};

pub struct Edition {
    pub life: Life,
    pub issue: Option<Report>,
    pub delivery: Option<Delivery>,
    pub decision: Option<Report>,
    pub verified: bool,
    pub retirement: Option<Value>,
    pub heard: bool,
}
impl Edition {
    pub fn new(life: Life) -> Self {
        Self {
            life,
            issue: None,
            delivery: None,
            decision: None,
            verified: false,
            retirement: None,
            heard: false,
        }
    }
    fn stages(&self) -> Vec<&'static str> {
        let mut stages = vec![];
        if self.issue.is_some() {
            stages.push("issue");
        }
        if self.delivery.is_some() {
            stages.extend(["consume", "receive"]);
        }
        if self.decision.is_some() {
            stages.push("decide");
        }
        stages
    }
    fn validate_before(&self, op: &str, setup: bool) -> Result<()> {
        let closed = self.life.closed;
        let retired = self.retirement.is_some();
        let issued = self.issue.is_some();
        let delivered = self.delivery.is_some();
        let decided = self.decision.is_some();
        let repeated = closed && retired && delivered && decided && self.heard && self.verified;
        let ok = match op {
            "prepare" => !issued && !closed && !retired,
            "issue" => !issued && !closed && !retired && self.verified,
            "dispatch" => !setup && (repeated || issued && !delivered && !decided && !closed),
            "decide" => !setup && (repeated || delivered && !decided && !closed),
            "recover" => {
                if setup {
                    issued && !closed && !delivered && !decided && self.verified
                } else {
                    repeated
                }
            }
            "retire" => release_allowed(closed, self.verified, issued, decided, delivered, setup),
            "inspect" => true,
            _ => false,
        };
        require!(ok, "invalid publication transition");
        Ok(())
    }
}
pub fn release_allowed(
    closed: bool,
    verified: bool,
    issued: bool,
    decided: bool,
    delivered: bool,
    setup: bool,
) -> bool {
    closed && verified && issued && decided && delivered != setup
}

#[derive(Default)]
pub struct Series {
    pub items: Vec<Edition>,
    pub calls: Vec<Value>,
}
#[derive(Default)]
pub struct Counts {
    pub events: usize,
    pub retired: usize,
    pub offered: usize,
    pub heard: usize,
}
fn basis(setup: bool) -> &'static str {
    if setup {
        "never_consumed"
    } else {
        "completed_proposal"
    }
}
fn decision(setup: bool) -> &'static str {
    if setup { "advanced" } else { "offered" }
}
pub fn slot_status(v: &Value, held: &Value, retired: &Value, reason: Option<&str>) -> Result<()> {
    require!(
        v.get("release_basis") == Some(&json!(reason))
            && v["slot"] == json!({"held_by":held,"retirement":retired}),
        "wrong held slot, release basis or disposition"
    );
    Ok(())
}
impl Series {
    pub fn counts(&self) -> Counts {
        let mut totals = Counts::default();
        for x in &self.items {
            totals.events += x.stages().len();
            totals.retired += usize::from(x.retirement.is_some());
            totals.offered += usize::from(x.delivery.is_some() && x.decision.is_some());
            totals.heard += usize::from(x.heard);
        }
        totals
    }
    fn held(&self, setup: bool, releasing: Option<usize>) -> Result<Value> {
        let mut result = Value::Null;
        for (i, x) in self.items.iter().enumerate() {
            if Some(i) == releasing || x.retirement.is_some() || x.issue.is_none() {
                continue;
            }
            require!(result.is_null(), "two occupied slots");
            let reason = if x.decision.is_some() {
                decision(setup)
            } else if x.delivery.is_some() {
                "awaiting_decision"
            } else {
                "awaiting_delivery"
            };
            result = json!({"revision":x.life.revision,"report":x.life.id,"reason":reason});
        }
        Ok(result)
    }
    pub fn start(
        &self,
        t: &mut Trial,
        i: usize,
        op: &str,
        endpoint: Option<&str>,
    ) -> Result<Process> {
        let x = self.items.get(i).ok_or("no matching edition")?;
        x.validate_before(op, t.plan.setup)?;
        let l = &x.life;
        let rev = l.revision.to_string();
        let inputs = l.dir.join("inputs");
        let keys = l.dir.join("keys/coordinator");
        let blobs = l.dir.join("blobs");
        let mut args = vec!["series", &rev, op];
        if op != "prepare" {
            args.push(&l.id);
        }
        if matches!(op, "prepare" | "issue") {
            args.push(text(&inputs)?);
        }
        if op == "dispatch" {
            let addr = endpoint
                .or_else(|| x.delivery.as_ref().map(|d| d.address.as_str()))
                .ok_or("no verified endpoint")?;
            args.extend([addr, text(&keys)?, text(&blobs)?]);
        }
        if op == "issue" {
            require!(
                self.held(t.plan.setup, None)?.is_null(),
                "slot still held before issue"
            );
        }
        let line = CommandLine::new(t, "report-coordinator", &l.publisher, &args)?;
        t.launch(line)
    }
    pub fn run(&mut self, t: &mut Trial, i: usize, op: &str) -> Result<()> {
        let r = self.start(t, i, op, None)?.finish(t)?;
        self.record(t, i, op, r, None)
    }
    pub fn delivered(
        &mut self,
        t: &Trial,
        i: usize,
        r: Report,
        address: String,
        trace: sampling::Trace,
    ) -> Result<()> {
        no_step(self.items[i].life.n, trace.step.is_some())?;
        self.record(t, i, "dispatch", r, Some((address, trace)))
    }
    fn record(
        &mut self,
        t: &Trial,
        i: usize,
        op: &str,
        r: Report,
        d: Option<(String, sampling::Trace)>,
    ) -> Result<()> {
        let setup = t.plan.setup;
        let x = &self.items[i];
        let l = &x.life;
        let v = r.json()?;
        let pid = r.birth.pid();
        let args = &r.birth.argv;
        let rev = l.revision;
        require!(
            r.birth.line.login == "publisher1"
                && args.len() >= 5
                && args[1] == "series"
                && args[2] == rev.to_string()
                && args[3] == op,
            "wrong series invocation"
        );
        let initial_decision = matches!(op, "decide" | "recover") && x.decision.is_none();
        let delivered = x.delivery.is_some() || d.is_some();
        let decided = x.decision.is_some() || initial_decision;
        let mut want = json!({"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED",
            "id":l.id,"task_id":l.control.task_id,"attempt_id":l.control.attempt_id,"revision":rev,
            "issued":x.issue.is_some() || op=="issue","consumed":delivered,"observation":delivered.then_some("eligible"),
            "decision":decided.then(||decision(setup)),"heard":x.heard,"cancellation":null,"cancel_rpc":null,"commit_ack":v["commit_ack"]});
        let mut acks = vec![audit::ack(t, &r, &v["commit_ack"])?];
        if d.is_some() {
            let at = audit::ack(t, &r, &v["consume_ack"])?;
            require!(at <= acks[0], "late consume ACK");
            acks.insert(0, at);
            want["consume_ack"] = v["consume_ack"].clone();
            let tick = json!({"event":"coordinator_tick_while_pending","task":l.control.task_id});
            require!(
                r.exit.stderr == format!("{tick}\n"),
                "expected one coordinator tick"
            );
        } else {
            require!(
                r.exit.stderr.is_empty(),
                "unexpected diagnostics or repeat RPC"
            );
        }
        let releasing = op == "retire" && x.retirement.is_none();
        if matches!(op, "inspect" | "retire") {
            let at = audit::ack(t, &r, &v["slot_commit_ack"])?;
            slot_ack(acks[0], at)?;
            acks.push(at);
            let retired = if releasing {
                let tr = &v["slot"]["retirement"];
                require!(
                    tr["basis"] == basis(setup) && tr["report"] == l.id && tr["revision"] == rev,
                    "wrong retirement"
                );
                tr
            } else {
                x.retirement.as_ref().unwrap_or(&Value::Null)
            };
            let held = self.held(setup, releasing.then_some(i))?;
            slot_status(&v, &held, retired, decided.then(|| basis(setup)))?;
            for field in ["slot", "slot_commit_ack", "release_basis"] {
                want[field] = v[field].clone();
            }
        }
        status(&v, &want)?;
        let write = releasing || initial_decision || d.is_some() || op == "issue";
        self.calls.push(json!({"revision":rev,"pid":pid,"op":op,"login":r.birth.line.login,"argv":args,"ack_ns":acks,"interval":[r.birth.before.ns,r.exit.output_at.ns,r.exit.ended.ns],"writes_journal":write}));
        let x = &mut self.items[i];
        if write {
            x.verified = false;
        }
        if let Some((address, trace)) = d {
            x.delivery = Some(Delivery {
                dispatch: r,
                address,
                trace,
                output: String::new(),
            });
        } else if initial_decision {
            x.decision = Some(r);
        } else if op == "issue" {
            x.issue = Some(r);
        } else if releasing {
            x.retirement = Some(v["slot"]["retirement"].clone());
        }
        Ok(())
    }
}

fn transaction(row: &Value, ids: &mut BTreeSet<u64>) -> Result<()> {
    let text = string(&row["committed_by"])?;
    let n = text.parse::<u64>()?;
    require!(
        n > 0 && n.to_string() == text && ids.insert(n) && row["login"] == "publisher1",
        "reused transaction or wrong publisher"
    );
    source::utc(string(&row["logged_at"])?)?;
    Ok(())
}
pub fn transactions(db: &Snapshot, s: &Series) -> Result<()> {
    let mut ids = BTreeSet::new();
    let mut seq = 0;
    for x in &s.items {
        let rev = x.life.revision;
        for stage in x.stages() {
            seq += 1;
            let row = db.one(
                EVENTS,
                &json!({"life":1,"revision":rev,"seq":seq,"stage":stage,"cancel_id":null}),
            )?;
            transaction(row, &mut ids)?;
        }
        if x.retirement.is_some() {
            transaction(
                db.one(RETIREMENTS, &json!({"life":1,"revision":rev}))?,
                &mut ids,
            )?;
        }
    }
    Ok(())
}

fn facts(db: &Snapshot, item: &Edition) -> Result<Value> {
    let rev = item.life.revision;
    let mut events = vec![];
    for stage in item.stages() {
        let r = db.one(EVENTS, &json!({"revision":rev,"stage":stage}))?;
        let sha = |name: &str| -> Result<Value> {
            Ok(if r[name].is_null() {
                Value::Null
            } else {
                json!(rawhash(&db::bytes(r, name)?))
            })
        };
        events.push(json!({"stage":stage,"seq":r["seq"],"transaction":r["committed_by"],"login":r["login"],
            "report":r["report"],"task":r["task"],"attempt":r["attempt"],"cancel_id":null,"generation":null,
            "body":sha("body")?,"payload":sha("payload")?,"blob":sha("blob")?}));
    }
    let candidate = if item.delivery.is_some() {
        let row = db.one(CANDIDATES, &json!({"revision":rev}))?;
        json!({"id":item.life.id,"sha256":rawhash(&db::bytes(row,"candidate")?),"span":rawhash(CLAIM.as_bytes())})
    } else {
        Value::Null
    };
    let mut roles = db.rows("emo_delivery.principals")?.to_vec();
    roles.sort_by(|a, b| a["duty"].as_str().cmp(&b["duty"].as_str()));
    Ok(
        json!({"registration":source::profile(&item.life,db)?,"participants":db.one("emo_episode.lives",&json!({"life":1}))?,"roles":roles,"events":events,"candidate":candidate}),
    )
}

pub fn fingerprint(r: &Value, expected: &Value) -> Result<()> {
    let raw = string(&r["facts_text"])?.as_bytes();
    require!(
        parse_bounded_json(raw)? == *expected
            && r["facts"] == *expected
            && r["fingerprint"] == sha256(raw),
        "different immutable facts or original PG text"
    );
    Ok(())
}

pub fn retirement(db: &Snapshot, item: &Edition, setup: bool) -> Result<()> {
    let Some(committed) = &item.retirement else {
        return Ok(());
    };
    let l = &item.life;
    require!(
        l.closed && item.decision.is_some() && setup != item.delivery.is_some(),
        "unverified release"
    );
    let row=db.one(RETIREMENTS,&json!({"life":1,"revision":l.revision,"report":l.id,"task":l.control.task_id,"attempt":l.control.attempt_id,"login":"publisher1","basis":basis(setup)}))?;
    fingerprint(row, &facts(db, item)?)?;
    let mut projected = row.clone();
    projected
        .as_object_mut()
        .ok_or("bad retirement row")?
        .remove("facts_text");
    require!(
        &projected == committed,
        "retirement returned by CLI differs from PG"
    );
    Ok(())
}
pub fn no_step(life: u64, stepped: bool) -> Result<()> {
    require!(life == 1 && !stepped, "source changed during decoding");
    Ok(())
}
pub fn status(actual: &Value, want: &Value) -> Result<()> {
    require!(
        actual.get("cancellation") == Some(&Value::Null)
            && actual.get("cancel_rpc") == Some(&Value::Null)
            && actual == want,
        "series status mismatch"
    );
    Ok(())
}
pub fn slot_ack(commit: u64, slot: u64) -> Result<()> {
    require!(commit <= slot, "slot ACK precedes commit");
    Ok(())
}
