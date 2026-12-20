//! New control copies only. No PG connection, success attestation or durable
//! storage in these tests. Real Azalea, the reference policy and W run together.
use super::*;

struct CopyJournal {
    first: i64,
    rows: History,
    calls: Vec<(Record, u64)>,
}
impl Journal for CopyJournal {
    fn epoch(&self) -> i64 {
        1
    }
    fn ingest(&mut self, r: &Record) -> Result<i64> {
        let seq = self.first + i64::try_from(self.calls.len())?;
        self.calls.push((r.clone(), guard::wall()?));
        Ok(seq)
    }
    fn commit(&mut self, c: &Change) -> Result<i64> {
        let new = &self.calls[self.rows.journal.len()..];
        ensure!(new.iter().map(|(r, _)| r).eq(&c.records), "input sequence");
        let times = self.calls.iter().map(|(_, t)| *t).collect::<Vec<_>>();
        self.rows = self.rows.next(c, self.first, &times)?;
        Ok(c.frame.revision)
    }
    fn read(&mut self) -> Result<History> {
        Ok(self.rows.clone())
    }
    fn delivery(&mut self, h: &History) -> Result<()> {
        ensure!(h == &self.rows, "changed copy");
        Ok(())
    }
}

fn observed(food: u32, first: i64) -> Result<(Setup, Series, History)> {
    let ready = Ready::prepare(food)?;
    let mut store = CopyJournal {
        first,
        rows: History::empty(&ready.setup.cfg)?,
        calls: vec![],
    };
    let series = ready.setup.collect(ready.input, &mut store, first)?;
    Ok((ready.setup, series, store.rows))
}

fn timelines(s: &Series, h: &History) -> Result<()> {
    let verify = |trace: &Trace| trace.verify(s.l, [&s.j, &s.p, &s.d], &h.utc_us);
    verify(&s.trace)?;
    s.trace.exchanges(s.l, &s.terminal)?;
    let mut late_hello = s.terminal.clone();
    late_hello["audit"]["turns"][0]["end_ns"] = json!((s.l + 1).to_string());
    assert!(s.trace.exchanges(s.l, &late_hello).is_err());
    for (i, name) in ["boot", "capture", "select", "finish"]
        .into_iter()
        .enumerate()
    {
        let mut late = s.clone();
        let outer_end = s.trace.span(name)?.end_ns;
        late.terminal["audit"]["turns"][i + 1]["end_ns"] = json!((outer_end + 1).to_string());
        assert!(late.trace.exchanges(s.l, &late.terminal).is_err());
        let error = late.reconstruct(h, 5).unwrap_err();
        assert!(error.to_string().contains("IPC outside"), "{error:#}");
    }
    let j = ns(&s.j["at_ns"])?;
    let p = ns(&s.p["at_ns"])?;
    let d = ns(&s.d["at_ns"])?;
    let i = ns(&s.cap["sample"]["received_ns"])?;
    let c = s.trace.span("R")?.end_ns;
    assert!(i <= j && j <= c && c <= p);
    // I still precedes C. A later J alone invalidates the observation.
    let mut late_j = s.j.clone();
    late_j["at_ns"] = json!((c + 1).to_string());
    assert!(
        s.trace
            .verify(s.l, [&late_j, &s.p, &s.d], &h.utc_us)
            .is_err()
    );
    for (label, t) in [
        ("R", j - 1),
        ("R", p + 1),
        ("R+1", p - 1),
        ("read.R+1", d + 1),
    ] {
        let mut copy = json!(s.trace);
        let call = copy
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|v| v["name"] == label)
            .unwrap();
        call["end_ns"] = json!(t);
        let copy: Trace = serde_json::from_value(copy)?;
        assert!(verify(&copy).is_err(), "clock {label} accepted");
    }
    let mut copy = json!(s.trace);
    copy.as_array_mut().unwrap().swap(3, 4);
    assert!(verify(&serde_json::from_value(copy)?).is_err());
    let mut copy = h.clone();
    copy.utc_us[2] = 0;
    assert!(
        s.trace
            .verify(s.l, [&s.j, &s.p, &s.d], &copy.utc_us)
            .is_err()
    );
    Ok(())
}

fn replace(doc: &mut Value, path: &str, replacement: Value) -> Result<()> {
    let mut data = raw(doc)?;
    let field = data.pointer_mut(path).ok_or_eyre("wrong mutation target")?;
    assert_ne!(*field, replacement);
    *field = replacement;
    let encoded = serde_json::to_string(&data)?;
    doc["sha256"] = json!(sha(encoded.as_bytes()));
    doc["json"] = json!(encoded);
    assert_eq!(raw(doc)?, data);
    Ok(())
}

fn plan_copies(s: &Series, h: &History) -> Result<()> {
    let origin = h.frames[0].parse()?;
    let mut r = json!({"writer":1,"commit_id":h.frames[0].id,"sha256":h.frames[0].sha256,
        "committed_ns":s.trace.span("R")?.end_ns,"read_ns":s.trace.span("read.R")?.end_ns});
    let check = |sel: &Value| verify_plan(&origin, &r, &s.p, sel);
    check(&s.selection)?;
    for (path, v) in [
        ("/state/state_revision", json!(2)),
        ("/state/writer_epoch", json!(2)),
        ("/identity/branch_id", json!("other")),
        ("/clock/world_boot_id", json!("other")),
        ("/clock/core_step", json!(1)),
        ("/goal_ref", json!("other")),
        ("/goal_epoch", json!(2)),
        ("/source/source_seq", json!(2)),
        ("/clock/game_tick", json!(39)),
        ("/not_before_game_tick", json!(39)),
        ("/expires_game_tick", json!(100)),
        ("/lease_duration_ms", json!(301)),
        ("/command_ttl_ms", json!(3999)),
        ("/preconditions/0/revision", json!(999)),
        ("/preconditions/1/revision", json!(999)),
        ("/preconditions/2/revision", json!(999)),
    ] {
        let mut sel = s.selection.clone();
        replace(&mut sel["outbox"]["a"], path, v)?;
        assert!(check(&sel).is_err(), "rehash {path}");
    }
    for kind in ["press", "release"] {
        let mut sel = s.selection.clone();
        replace(&mut sel["outbox"][kind], "/hand", json!("off"))?;
        assert!(check(&sel).is_err());
    }
    let mut sel = s.selection.clone();
    replace(&mut sel["anchor"], "/id", json!("other"))?;
    assert!(check(&sel).is_err());
    let mut sel = s.selection.clone();
    let doc = &mut sel["outbox"]["a"];
    let changed = format!("{} ", text(&doc["json"])?);
    doc["sha256"] = json!(sha(changed.as_bytes()));
    doc["json"] = json!(changed);
    assert!(check(&sel).is_err());
    r["commit_id"] = json!("other");
    assert!(verify_plan(&origin, &r, &s.p, &s.selection).is_err());
    Ok(())
}

fn cold_copies(s: &Series, h: &History) -> Result<()> {
    s.reconstruct(h, 5)?;
    let altered = |copy: &History| -> Result<()> {
        let bytes = serde_json::to_vec(copy)?;
        assert_ne!(fingerprint(h)?, sha(&bytes));
        let rehashed: History = serde_json::from_slice(&bytes)?;
        assert_eq!(fingerprint(&rehashed)?, sha(&bytes));
        assert!(s.reconstruct(&rehashed, 5).is_err());
        Ok(())
    };
    let mut copy = h.clone();
    copy.journal.truncate(3);
    altered(&copy)?;
    let mut copy = h.clone();
    copy.journal[0].cursor.5 += 1;
    altered(&copy)?;
    let mut copy = h.clone();
    copy.journal[1].original.push(' ');
    copy.journal[1].sha256 = sha(copy.journal[1].original.as_bytes());
    altered(&copy)?;
    let mut copy = h.clone();
    copy.applications.swap(0, 2);
    altered(&copy)?;
    let mut copy = h.clone();
    copy.applications[0].1 = 2;
    altered(&copy)?;
    let mut copy = h.clone();
    copy.frames[0].sha256 = h.frames[1].sha256.clone();
    altered(&copy)?;
    let mut copy = h.clone();
    let mut state = copy.frames[1].parse()?;
    state["parent"]["commit_id"] = json!(h.frames[1].id);
    copy.frames[1].original = serde_json::to_string(&state)?;
    copy.frames[1].sha256 = sha(copy.frames[1].original.as_bytes());
    altered(&copy)?;
    let mut copy = h.clone();
    copy.messages.clear();
    altered(&copy)?;
    let mut copy = h.clone();
    copy.messages.push(h.messages[0].clone());
    altered(&copy)?;
    let mut copy = h.clone();
    let payload = &mut copy.messages[0];
    let mut value = payload.parse()?;
    replace(&mut value["press"], "/slot", json!(44))?;
    payload.original = serde_json::to_string(&value)?;
    payload.sha256 = sha(payload.original.as_bytes());
    altered(&copy)?;
    let mut copy = s.clone();
    copy.decision["decision"]["choice"]["ranking"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    assert!(copy.reconstruct(h, 5).is_err());
    let mut copy = s.clone();
    copy.decision["decision"]["choice"]["selected"] = json!("observe");
    assert!(copy.reconstruct(h, 5).is_err());
    let mut copy = s.clone();
    copy.terminal["checked"]["last_upper"] = json!(99);
    assert!(copy.reconstruct(h, 5).is_err());
    let mut copy = s.clone();
    copy.setup.goal["active"] = json!(false);
    assert!(copy.reconstruct(h, 5).is_err());
    Ok(())
}

#[test]
fn explicit_worker_or_no_launch_and_two_series_controls() -> Result<()> {
    if std::env::var_os("EMO_OWN_DEADLINE").is_some() {
        let (a, first, h0) = observed(20, 1)?;
        let (b, second, h1) = observed(6, 5)?;
        let pair = [first, second];
        let rows = [h0, h1];
        let setups = [a, b];
        let peer = &pair[0].terminal["audit"]["peer"];
        let owner = &peer["parent"];
        assert_eq!(owner[0], std::process::id());
        verify_peers(&pair, owner)?;
        let mut foreign = owner.clone();
        foreign[1] = json!("0");
        assert!(verify_peers(&pair, &foreign).is_err());
        for key in ["child", "nonce", "parent"] {
            let mut wrong = pair.clone();
            wrong[1].terminal["audit"]["peer"][key] = if key == "parent" {
                foreign.clone()
            } else {
                peer[key].clone()
            };
            assert!(verify_peers(&wrong, owner).is_err());
        }
        let summary = audit(&setups, &pair, &rows)?;
        println!(
            "AC1–5 AC7 real offline events, reference and worker, PG control copies only {summary}"
        );
        assert_eq!(summary["pending_outbox"], 1);
        assert!(rows[0].messages.is_empty());
        assert_eq!(rows[1].messages.len(), 1);
        assert!(audit(&setups, &pair, &rows[..1]).is_err());
        assert!(audit(&[setups[1].clone(), setups[0].clone()], &pair, &rows).is_err());
        timelines(&pair[1], &rows[1])?;
        plan_copies(&pair[1], &rows[1])?;
        cold_copies(&pair[1], &rows[1])?;
        println!(
            "AC3–8 D E F chronology, provenance, pending payload, rehashed application/parent/row/ranking controls reached"
        );
    } else {
        assert!(wire::Wire::open().is_err());
        ensure!(!std::env::current_exe()?.starts_with("/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada/emo-development/cargo-own-preflight"),
            "registered offline check requires its worker");
        println!(
            "No EMO_OWN_DEADLINE, launch refusal checked only. No registered integration evidence."
        );
    }
    Ok(())
}
