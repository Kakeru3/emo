//! One live reference choice. The cold path uses neither a writer nor the
//! worker process. It reconstructs both proposed changes from the originals.
use super::*;
use guard::{Trace, Watch};
use ledger::{Change, History, Journal, Record};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Setup {
    cfg: Value,
    goal: Value,
    actual: Value,
}

pub(super) struct Ready {
    pub(super) setup: Setup,
    input: input::Collector,
}

fn goal(cfg: &Value) -> Value {
    json!({"id":cfg["goal"],"revision":1,"epoch":1,"active":true,"kind":"body_maintenance"})
}

impl Ready {
    pub(super) fn prepare(food: u32) -> Result<Self> {
        let input = input::Collector::synthetic(food)?;
        let cfg = wire::registration(71, input.ecs().parse()?, 1)?;
        let actual = Watch::new(&cfg).observe(&input.ecs(), 1)?;
        let goal = goal(&cfg);
        Ok(Self {
            setup: Setup { cfg, goal, actual },
            input,
        })
    }

    pub(super) fn run(self, db: &cluster::Db, first: i64) -> Result<Series> {
        let mut pg = ledger::Pg::open(db, &self.setup.cfg)?;
        self.setup.collect(self.input, &mut pg, first)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Series {
    setup: Setup,
    l: u64,
    trace: Trace,
    boot: Value,
    j: Value,
    cap: Value,
    decision: Value,
    p: Value,
    selection: Value,
    d: Value,
    terminal: Value,
    read_r: String,
    read_next: String,
}

fn confirm(
    trace: &mut Trace,
    storage: &mut impl Journal,
    h: &History,
    change: &Change,
    first: i64,
) -> Result<History> {
    let second = change.frame.revision == 2;
    let names: &[&str] = if second {
        &["ingest.P"]
    } else {
        &["ingest.F", "ingest.U", "ingest.J"]
    };
    ensure!(names.len() == change.records.len(), "application count");
    for (i, (label, record)) in names.iter().zip(&change.records).enumerate() {
        let seq = trace.call(label, || storage.ingest(record))?;
        ensure!(
            seq == first + i64::try_from(h.journal.len() + i)?,
            "ingest order"
        );
    }
    let revision = trace.call(if second { "R+1" } else { "R" }, || storage.commit(change))?;
    ensure!(revision == change.frame.revision, "commit revision");
    let read = trace.call(if second { "read.R+1" } else { "read.R" }, || {
        storage.read()
    })?;
    ensure!(
        read == h.next(change, first, &read.utc_us)?,
        "different committed rows"
    );
    Ok(read)
}

impl Setup {
    fn collect(
        &self,
        mut source: input::Collector,
        storage: &mut impl Journal,
        first: i64,
    ) -> Result<Series> {
        let cfg = &self.cfg;
        let mut live = Watch::new(cfg);
        let mut trace = Trace::default();
        let mut w = wire::Wire::open()?;
        let actual = live.observe(&source.ecs(), storage.epoch())?;
        exact(&actual, &self.actual, "activation")?;
        let l = now()?;
        let boot = trace.call("boot", || w.boot(cfg, &actual, l))?;
        guard::wait_tick(l, 19)?;
        let j = trace.call("J", || {
            let current = live.observe(&source.ecs(), storage.epoch())?;
            source.j(cfg, &current)
        })?;
        let cap = trace.call("capture", || w.capture(&input::cut(&j), &j["f"], &j["u"]))?;
        let initial = self.initial(&j, &cap)?;
        let base = confirm(&mut trace, storage, &History::empty(cfg)?, &initial, first)?;
        let r = base.evidence(&trace)?;
        let read_r = fingerprint(&base)?;

        // The HUD is deserialized from the independent SQL read. No case
        // parameter or future measurement crosses this decision boundary.
        let decision = trace.call("decision", || choose(&base))?;
        let p = trace.call("P", || {
            let current = live.observe(&source.ecs(), storage.epoch())?;
            source.p(&current)
        })?;
        let meal = selected(&decision)?;
        let selection = trace.call("select", || w.select(&input::cut(&p), &r, meal))?;
        let next = self.next(&base, &r, &p, &decision, &selection)?;
        let saved = confirm(&mut trace, storage, &base, &next, first)?;
        trace.call("delivery", || storage.delivery(&saved))?;
        let r1 = saved.evidence(&trace)?;
        let read_next = fingerprint(&saved)?;
        guard::wait_tick(l, 39)?;
        let d = trace.call("D", || {
            let current = live.observe(&source.ecs(), storage.epoch())?;
            source.d(&current)
        })?;
        let terminal = trace.call("finish", || w.finish(&input::cut(&d), &r1))?;
        let series = Series {
            setup: self.clone(),
            l,
            trace,
            boot,
            j,
            cap,
            decision,
            p,
            selection,
            d,
            terminal,
            read_r,
            read_next,
        };
        series.verify_boundaries(&saved, &r, &r1)?;
        Ok(series)
    }

    fn initial(&self, j: &Value, cap: &Value) -> Result<Change> {
        let cfg = &self.cfg;
        let b = &cfg["binding"];
        let cut = input::cut(j);
        let i = cut["rows"]
            .as_array()
            .ok_or_eyre("J rows")?
            .iter()
            .find(|row| row["cursor"] == 1)
            .ok_or_eyre("periodic I")?;
        let goal_info = goal(cfg);
        ensure!(
            self.goal == goal_info && cut["facts"]["goal"] == json!([cfg["goal"], 1, true]),
            "inactive or replaced goal"
        );
        let own = json!({"type":"own","record":cfg["j"],"binding":b,"ingress":cut["processed"],
           "sync":{"source":[b["world"][0],b["world"][1],b["world"][2],cfg["own"][0],cfg["own"][1],1],
           "clock":b["clock"],"login":b["login"],"connection":b["connection"],"ingress":i["seq"],
           "received_ns":i["at_ns"],"tick":19,"world_ms":950},
           "received_at":j["utc"],"applied_revision":1,"facts":cut["facts"]});
        let mut records = Vec::new();
        for kind in ["f", "u", "j"] {
            let original = text(&cap[kind]["json"])?;
            let rec = Record::new(cfg, kind, original)?;
            let doc = raw(&cap[kind])?;
            if kind == "j" {
                ensure!(doc == own, "capture is not Selection.input_value");
            } else {
                let (_, _, _, id, boot, seq) = &rec.cursor;
                ensure!(
                    serde_json::to_string(&j[kind])? == original
                        && doc["record_id"] == rec.id
                        && doc["source"]
                            == json!({"source_id":id,"source_boot_id":boot,"source_seq":seq})
                        && doc["identity"]
                            == json!({"agent_id":b["agent"],"branch_id":b["branch"],"run_id":b["run"]})
                        && doc["clock"]
                            == json!({"world_id":b["world"][0],"world_epoch":b["world"][1],
                    "world_boot_id":b["world"][2],"game_tick":19,"world_sim_time_ms":950,
                    "core_step":0,"sim_time_ms":0,"received_at":j["utc"]}),
                    "wrong observation source"
                );
            }
            records.push(rec);
        }
        ensure!(
            j["f"]["own_inventory"] == j["u"]["inventory"] && j["f"]["sensor_sequence"] == 2,
            "inventory disagreement"
        );
        let state = json!({"revision":1,"step":0,"sim_time_ms":0,"parent":null,"registration":self,
            "unresolved":false,"reference_profile":hud::PROFILE,"applied":references(&records),
            "observation":j,"capture":cap});
        Change::new(cfg, records, state, &Value::Null)
    }

    fn next(
        &self,
        base: &History,
        r: &Value,
        p: &Value,
        decision: &Value,
        selection: &Value,
    ) -> Result<Change> {
        let cfg = &self.cfg;
        let out = &selection["outbox"];
        let meal = selected(decision)?;
        if meal {
            let origin = base.frames.first().ok_or_eyre("no origin")?.parse()?;
            verify_plan(&origin, r, p, selection)?;
        } else {
            ensure!(
                out.is_null() && selection["anchor"].is_null() && selection["bound_ns"].is_null(),
                "consume evidence without meal"
            );
        }
        let selection_input = json!({"type":"choice","record":ledger::key(cfg,"choice")?,"base":r,
            "observations":references(&base.journal),"decision":decision,"cut":p,"registration":selection});
        let record = Record::new(cfg, "p", &serde_json::to_string(&selection_input)?)?;
        let state = json!({"revision":2,"step":1,"sim_time_ms":100,"parent":r,
            "binding":cfg["binding"],"applied":[record.reference()],"choice":selection_input,
            "intent_status":if meal {Some("COMMITTED")} else {None},
            "delivery":if meal {Some("Pending")} else {None},"enqueued":false});
        Change::new(cfg, vec![record], state, out)
    }
}

fn references(records: &[Record]) -> Vec<Value> {
    records.iter().map(Record::reference).collect()
}

fn raw(doc: &Value) -> Result<Value> {
    let s = text(&doc["json"])?;
    let value: Value = serde_json::from_str(s)?;
    ensure!(
        doc["sha256"] == sha(s.as_bytes()) && serde_json::to_string(&value)? == s,
        "raw document bytes"
    );
    Ok(value)
}

fn choose(base: &History) -> Result<Value> {
    let state = base.frames.first().ok_or_eyre("no R")?.parse()?;
    let h: hud::Hud = serde_json::from_value(state["observation"]["hud"].clone())?;
    ensure!(
        state["revision"] == 1
            && state["unresolved"] == false
            && state["reference_profile"] == hud::PROFILE
            && h.food().is_some()
            && h.survival,
        "incomplete choice state"
    );
    Ok(
        json!({"eligibility":{"meal":h.eligibility(),"rest":"living_survival","observe":"living_survival"},
        "illustrative":true,"decision":hud::decision(&h,false)?}),
    )
}

fn selected(value: &Value) -> Result<bool> {
    match text(&value["decision"]["choice"]["selected"])? {
        "meal" => Ok(true),
        "observe" | "rest" => Ok(false),
        _ => eyre::bail!("ineligible choice"),
    }
}

fn verify_plan(origin: &Value, r: &Value, p: &Value, selection: &Value) -> Result<()> {
    let cfg = &origin["registration"]["cfg"];
    let b = &cfg["binding"];
    let at = &origin["observation"];
    let facts = &input::cut(at)["facts"];
    let anchor = raw(&selection["anchor"])?;
    ensure!(
        anchor["revision"] == 1
            && anchor["kind"] == "Anchor"
            && anchor["parent"].is_null()
            && anchor["selected_ns"] == p["at_ns"]
            && ns(&anchor["committed_ns"])? == r["committed_ns"]
            && anchor["id"] == r["commit_id"]
            && selection["anchor"]["sha256"] != r["sha256"],
        "local selection anchor"
    );
    let out = &selection["outbox"];
    let a = raw(&out["a"])?;
    ensure!(
        a["identity"] == at["f"]["identity"]
            && a["clock"] == at["f"]["clock"]
            && a["state"]
                == json!({"agent_id":b["agent"],"branch_id":b["branch"],"writer_epoch":r["writer"],
            "state_revision":1,"config_digest":cfg["config"],"model_bundle_id":cfg["model"]})
            && a["source"]
                == json!({"source_id":cfg["coordinator"][0],"source_boot_id":cfg["coordinator"][1],"source_seq":1})
            && a["goal_ref"] == cfg["goal"]
            && a["goal_epoch"] == 1
            && a["embodiment_epoch"] == 1,
        "intent provenance"
    );
    ensure!(
        a["not_before_game_tick"] == 19
            && a["expires_game_tick"] == 99
            && a["command_ttl_ms"] == 4000
            && a["lease_duration_ms"] == 300
            && a["retry_policy"] == "reconcile_before_retry"
            && a["command"] == json!({"type":"consume","item_ref":"minecraft:apple","quantity":1}),
        "intent terms"
    );
    let deps = a["preconditions"]
        .as_array()
        .ok_or_eyre("missing preconditions")?;
    ensure!(deps.len() == 3, "preconditions");
    for (kind, id, rev) in [
        ("body", &b["body"], &facts["body"][0]),
        ("inventory", &cfg["inventory"], &facts["inventory"][2]),
        ("goal", &cfg["goal"], &cfg["goal_revision"]),
    ] {
        ensure!(
            deps.contains(&json!({"resource_type":kind,"resource_id":id,"revision":rev})),
            "wrong intent precondition"
        );
    }
    let operation = json!({"message":out["message_id"],"record":a["record_id"],"action":a["action_id"],
        "step":a["step_id"],"parent":a["parent_intent_id"],"goal":a["goal_ref"]});
    for (name, kind) in [("press", "press"), ("release", "conditional_release")] {
        ensure!(
            raw(&out[name])?
                == json!({"type":kind,"binding":b,"operation":operation,
            "selected_ns":p["at_ns"],"intent":out["a"]["wire_sha256"],"hand":"main",
            "slot":facts["inventory"][3]}),
            "local plan marker"
        );
    }
    Ok(())
}

impl Series {
    fn verify_boundaries(&self, saved: &History, r: &Value, r1: &Value) -> Result<()> {
        let cfg = &self.setup.cfg;
        let j = input::cut(&self.j);
        let p = input::cut(&self.p);
        let d = input::cut(&self.d);
        let actual = &self.setup.actual;
        let mut watch = Watch::new(cfg);
        ensure!(
            watch.observe(text(&actual["ecs"])?, 1)? == *actual,
            "launch"
        );
        for cut in [&j, &p, &d] {
            ensure!(
                cut["actual"] == *actual && cut["facts"] == j["facts"],
                "lost premise"
            );
        }
        self.trace
            .verify(self.l, [&self.j, &self.p, &self.d], &saved.utc_us)?;
        self.trace.exchanges(self.l, &self.terminal)?;
        let meal = selected(&self.decision)?;
        if meal {
            let expected = guard::deadline(self.l, ns(&p["at_ns"])?, ns(&d["at_ns"])?)?;
            ensure!(
                self.terminal["checked"] == expected && self.selection["bound_ns"] == expected["B"],
                "original deadline"
            );
        } else {
            ensure!(self.terminal["checked"].is_null(), "unexpected deadline");
        }
        wire::verify(
            cfg,
            actual,
            self.l,
            &j,
            &self.j["f"],
            &self.j["u"],
            &p,
            r,
            meal,
            &d,
            r1,
            &self.boot,
            &self.cap,
            &self.selection,
            &self.terminal,
        )?;
        Ok(())
    }

    // No DB write handles, worker, clock acquisition or intent issuance here.
    fn reconstruct(&self, h: &History, first: i64) -> Result<()> {
        let cfg = &self.setup.cfg;
        input::replay(cfg, &self.j, &self.p, Some(&self.d))?;
        let change = self.setup.initial(&self.j, &self.cap)?;
        let times = h.utc_us.get(..3).ok_or_eyre("initial receipts")?;
        let base = History::empty(cfg)?.next(&change, first, times)?;
        ensure!(
            fingerprint(&base)? == self.read_r && h.frames.first() == base.frames.first(),
            "initial read does not match recovered R"
        );
        let decision = choose(&base)?;
        exact(&decision, &self.decision, "candidate ranking")?;
        let r = base.evidence(&self.trace)?;
        let change = self
            .setup
            .next(&base, &r, &self.p, &decision, &self.selection)?;
        let expected = base.next(&change, first, &h.utc_us)?;
        ensure!(
            h == &expected && fingerprint(h)? == self.read_next,
            "cold SQL history"
        );
        let r1 = h.evidence(&self.trace)?;
        self.verify_boundaries(h, &r, &r1)
    }
}

/// Use the original capture process for both checks, even during cold recovery.
pub(super) fn verify_peers(pair: &[Series; 2], parent: &Value) -> Result<()> {
    let [first, second] = pair.each_ref().map(|s| &s.terminal["audit"]["peer"]);
    ensure!(
        first["parent"] == *parent
            && second["parent"] == *parent
            && first["nonce"] != second["nonce"]
            && first["child"] != second["child"],
        "IPC capture owner or per-series process reuse"
    );
    Ok(())
}

pub(super) fn audit(setups: &[Setup; 2], pair: &[Series; 2], rows: &[History]) -> Result<Value> {
    ensure!(
        rows.len() == 2
            && setups[0].cfg["binding"]["agent"] != setups[1].cfg["binding"]["agent"]
            && setups[0].cfg["binding"]["run"] != setups[1].cfg["binding"]["run"]
            && pair[0].trace.span("finish")?.end_ns <= pair[1].l,
        "two independent ordered series"
    );
    let mut cases = Vec::new();
    for (((first, food, eligibility, choice), setup), s) in
        [(1, 20, "full", "observe"), (5, 6, "eligible", "meal")]
            .into_iter()
            .zip(setups)
            .zip(pair)
    {
        exact(&s.setup, setup, "pre-registration")?;
        let scope = ledger::scope(&setup.cfg)?;
        let h = rows
            .iter()
            .find(|h| h.agent == scope.agent_id && h.branch == scope.branch_id)
            .ok_or_eyre("missing history")?;
        s.reconstruct(h, first)?;
        let hud: hud::Hud = serde_json::from_value(s.j["hud"].clone())?;
        let main = hud.main.as_ref().ok_or_eyre("main hand")?;
        ensure!(
            hud.food() == Some(food)
                && hud.eligibility() == eligibility
                && main.slot == 36
                && main.count == 3
                && s.decision["decision"]["choice"]["selected"] == choice,
            "wrong reference contrast"
        );
        cases.push(json!({"scope":setup.cfg["binding"],"food":food,"eligibility":eligibility,
            "choice":choice,"frames":h.frames.len(),"applied":h.applications.len(),"messages":h.messages.len(),
            "L":s.l,"I":s.cap["sample"]["received_ns"],"J":s.j["at_ns"],
            "C":s.trace.span("R")?.end_ns,"R_read":s.trace.span("read.R")?.end_ns,
            "P":s.p["at_ns"],"C0":s.trace.span("R+1")?.end_ns,
            "next_read":s.trace.span("read.R+1")?.end_ns,"D":s.d["at_ns"],
            "deadline":s.terminal["checked"],"delivery":if h.messages.is_empty(){None}else{Some("Pending")}}));
    }
    ensure!(
        rows.iter().map(|h| h.messages.len()).sum::<usize>() == 1,
        "outbox count"
    );
    Ok(
        json!({"qualification":"NOT_QUALIFIED","purpose":"REFERENCE_ONLY","cases":cases,
        "recorded_inputs":8,"applied":8,"frames":4,"pending_outbox":1,"reservation":0,"claims":0,
        "admissions":0,"receipt":0,"enqueue":0,"press_events":0,"release_events":0,"E":null,
        "executed":0,"attribution":0,"outcomes":0,"learning":hud::credits()}),
    )
}

#[cfg(test)]
mod tests;
