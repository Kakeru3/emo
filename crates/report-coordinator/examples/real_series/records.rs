//! A private offer, individual receipt and receipt-derived memory are
//! different facts. The cutoff applies to history/read, not to my_reports.
use super::*;
use db::{authenticated, bytes};
use slot::Series;
use source::{CANDIDATES, FRAMES, RECORDS};

const SCHEMA: &str = "reference.private-report-reception.v1";

pub fn episode_id(agent: &str, report: &str) -> Result<String> {
    Ok(format!(
        "ep.{}",
        hash(&json!([
            agent, "life", "delivery", SCHEMA, report, "observed"
        ]))?
    ))
}

fn frame(db: &Snapshot, agent: &str, revision: u64) -> Result<String> {
    let row = db.one(
        FRAMES,
        &json!({"agent_id":agent,"branch_id":"life","revision":revision}),
    )?;
    Ok(rawhash(&authenticated(row, "state_bytes", "state_digest")?))
}

pub fn private_entry(
    agent: &str,
    id: &str,
    earlier: &Value,
    worker: &Value,
    heard: &str,
    at: &str,
) -> Result<Value> {
    let payload = json!({"recipient":"receiver1","heard":CLAIM,"receipt_revision":5,
        "worker_result_digest":sha256(&serde_json::to_vec(worker)?),
        "model":language_worker::MODEL_SHA256,"view":worker["lineage"]["view_sha256"],"input_source":earlier});
    Ok(
        json!({"profile":"reference.episode.v1","scope":[agent,"life","delivery"],"id":episode_id(agent,id)?,"cue":id,
        "kind":"observed","source_revision":5,"source_ms":60000,"frame_sha256":heard,
        "available_revision":7,"available_ms":90000,"available_frame":at,
        "source":{"producer":"receiver1","schema":SCHEMA,"id":id,"codec":"canonical-json","schema_digest":null,
            "sha256":sha256(&serde_json::to_vec(&payload)?),"payload":payload},
        "facts":{"issued_self_report":CLAIM,"receiver":"receiver1","epistemic_status":"self_estimate"},
        "claim":null,"interpretation":null,"earlier_episode":earlier}),
    )
}
pub fn verify_private(row: &Value, expected: &Value, ordinals: &mut BTreeSet<u64>) -> Result<()> {
    let ord = number(&row["ord"])?;
    require!(
        row["life"] == 1
            && row["id"] == expected["id"]
            && row["available"] == 7
            && row["origin"] == 5
            && row["cue"] == expected["cue"]
            && row["kind"] == "observed"
            && matches!(ord, 7 | 8)
            && authenticated(row, "entry", "digest")? == serde_json::to_vec(expected)?
            && ordinals.insert(ord),
        "invalid private episode or reused ordinal"
    );
    source::utc(string(&row["recorded_at"])?)?;
    Ok(())
}
pub fn private_entries(db: &Snapshot, s: &Series) -> Result<()> {
    let mut ordinals = BTreeSet::new();
    for x in &s.items {
        let l = &x.life;
        require!(x.heard, "unheard private episode");
        let candidate = db.one(CANDIDATES, &json!({"id":l.id,"revision":l.revision}))?;
        let archive: Value = strict(&bytes(candidate, "candidate")?)?;
        let worker = &archive["worker"];
        require!(
            worker["lineage"]["view_sha256"] == sha256(&serde_json::to_vec(&l.m["view"])?)
                && worker["lineage"]["model_sha256"] == language_worker::MODEL_SHA256,
            "different model or view lineage"
        );
        let expected = private_entry(
            &l.agent,
            &l.id,
            &l.m["source_episode"],
            worker,
            &frame(db, &l.agent, 5)?,
            &frame(db, &l.agent, 7)?,
        )?;
        let row = db.one(RECORDS, &json!({"id":expected["id"]}))?;
        verify_private(row, &expected, &mut ordinals)?;
    }
    require!(ordinals == BTreeSet::from([7, 8]), "missing private record");
    Ok(())
}

#[derive(Default)]
pub struct Reads {
    pub calls: Vec<Value>,
    pub histories: Vec<usize>,
    pub lists: usize,
    pub hearings: usize,
    pub recaptures: usize,
}
pub fn ids(v: &Value, want: &[String]) -> Result<()> {
    let values = array(&v["ids"])?;
    let found = values
        .iter()
        .map(|s| Ok(string(s)?.to_owned()))
        .collect::<Result<BTreeSet<_>>>()?;
    require!(
        values.len() == found.len()
            && found.len() == want.len()
            && found == want.iter().cloned().collect()
            && v == &json!({"at":7,"source":5,"ids":values}),
        "wrong capture set or duplicate id"
    );
    Ok(())
}

pub fn projection(rows: &[Value], at: u64) -> Result<Value> {
    let mut out = BTreeMap::new();
    for row in rows {
        if number(&row["available"])? > at {
            continue;
        }
        let raw = authenticated(row, "entry", "digest")?;
        let entry: Value = strict(&raw)?;
        let ord = number(&row["ord"])?;
        require!(
            row["available"] == entry["available_revision"]
                && row["id"] == entry["id"]
                && out
                    .insert(
                        ord,
                        json!({"id":row["id"],"ordinal":ord,"sha256":rawhash(&raw),"episode":entry})
                    )
                    .is_none(),
            "invalid history row"
        );
    }
    Ok(Value::Array(out.into_values().collect()))
}

impl Reads {
    fn run(&mut self, t: &mut Trial, login: &str, args: &[&str], head: u64) -> Result<Value> {
        let report = t.run("episode-memory", login, args)?;
        require!(report.exit.stderr.is_empty(), "memory diagnostics");
        let result = report.json()?;
        self.calls.push(
            json!({"login":login,"pid":report.birth.pid(),"argv":report.birth.argv,"head":head,
            "interval":[report.birth.before.ns,report.exit.output_at.ns,report.exit.ended.ns],
            "result":sha256(report.exit.stdout.as_bytes())}),
        );
        Ok(result)
    }
    pub fn inbox(&mut self, t: &mut Trial, s: &Series, head: u64) -> Result<()> {
        let mut ids = s
            .items
            .iter()
            .filter(|x| x.delivery.is_some() && x.decision.is_some())
            .map(|x| &x.life.id)
            .collect::<Vec<_>>();
        ids.sort();
        let expected = ids
            .iter()
            .map(|id| json!({"id":id,"offered":CLAIM}))
            .collect::<Vec<_>>();
        require!(
            self.run(t, "receiver1", &["inbox"], head)? == json!(expected),
            "unexpected offered list"
        );
        self.lists += 1;
        Ok(())
    }
    pub fn hear(&mut self, t: &mut Trial, s: &mut Series, i: usize, head: u64) -> Result<()> {
        let x = &mut s.items[i];
        require!(
            x.delivery.is_some()
                && x.decision.is_some()
                && x.retirement.is_some()
                && x.verified
                && (x.heard || head == 5),
            "premature individual reception"
        );
        let v = self.run(t, "receiver1", &["inbox", &x.life.id], head)?;
        require!(
            v == json!({"id":x.life.id,"heard":CLAIM}),
            "individual reception mismatch"
        );
        x.heard = true;
        self.hearings += 1;
        Ok(())
    }
    pub fn pre_capture_history(&mut self, t: &mut Trial) -> Result<Value> {
        let got = self.run(t, "actor1", &["history", "7"], 7)?;
        require!(array(&got)?.len() == 6, "premature receipt history");
        self.histories.push(6);
        Ok(got)
    }
    pub fn history(&mut self, t: &mut Trial, db: &Snapshot, at: u64, n: usize) -> Result<()> {
        let expected = projection(db.rows(RECORDS)?, at)?;
        let got = self.run(t, "actor1", &["history", &at.to_string()], 7)?;
        require!(
            array(&got)?.len() == n && got == expected,
            "wrong history, order or cutoff"
        );
        self.histories.push(n);
        Ok(())
    }
    pub fn read(&mut self, t: &mut Trial, db: &Snapshot, l: &Life) -> Result<()> {
        let id = episode_id(&l.agent, &l.id)?;
        let row = db.one(RECORDS, &json!({"id":id,"available":7}))?;
        let v = self.run(t, "actor1", &["read", &id, "7"], 7)?;
        require!(
            serde_json::to_vec(&v)? == authenticated(row, "entry", "digest")?,
            "history and individual read differ"
        );
        Ok(())
    }
    pub fn recapture(&mut self, t: &mut Trial, s: &Series, h: &life::History) -> Result<()> {
        let mut expected = array(&h.visits[1].captured["ids"])?
            .iter()
            .map(|v| Ok(string(v)?.to_owned()))
            .collect::<Result<Vec<_>>>()?;
        if !t.plan.setup {
            for item in &s.items {
                require!(item.heard, "missing private receipt");
                expected.push(episode_id(&h.agent, &item.life.id)?);
            }
        }
        let v = self.run(t, ADMIN, &["capture", &h.agent, "life", "delivery", "5"], 7)?;
        ids(&v, &expected)?;
        self.recaptures += 1;
        Ok(())
    }
}
