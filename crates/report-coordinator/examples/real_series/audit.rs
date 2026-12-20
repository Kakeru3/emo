//! Inspect the original body, payload and candidate independently of the
//! coordinator's private journal modules. Successful paths have no packed
//! metadata, rejection, cancellation or tentative decision.
use super::*;
use emo_contracts::Envelope;
use language_worker::{RESULT, TASK};
use worker_rpc::coordinator::response::{self, Reply};

pub fn clock(domain: &str, s: &Value) -> Result<u64> {
    require!(
        s["domain"] == domain && !domain.is_empty(),
        "wrong monotonic domain"
    );
    require_keys(s, &["domain", "ns"])?;
    number(&s["ns"])
}
pub fn ack_at(domain: &str, pid: u32, bounds: [u64; 3], v: &Value) -> Result<u64> {
    require_keys(v, &["pid", "at", "utc_ns"])?;
    let at = clock(domain, &v["at"])?;
    let utc = string(&v["utc_ns"])?;
    let n = utc.parse::<u64>()?;
    let [before, read, end] = bounds;
    require!(
        n > 0
            && n.to_string() == utc
            && v["pid"] == pid
            && before <= at
            && at <= read
            && read <= end,
        "unbound ACK"
    );
    Ok(at)
}
pub fn ack(t: &Trial, r: &Report, v: &Value) -> Result<u64> {
    ack_at(
        &t.plan.host.domain,
        r.birth.pid(),
        [r.birth.before.ns, r.exit.output_at.ns, r.exit.ended.ns],
        v,
    )
}
pub fn window(domain: &str, v: &Value) -> Result<(u64, u64)> {
    require_keys(v, &["start", "end_ns"])?;
    let start = clock(domain, &v["start"])?;
    let end = start.checked_add(WINDOW).ok_or("window overflow")?;
    require!(number(&v["end_ns"])? == end, "changed deadline");
    Ok((start, end))
}
pub fn order(times: &[u64], end: u64) -> Result<()> {
    require!(
        !times.is_empty()
            && times.windows(2).all(|pair| pair[0] <= pair[1])
            && times[times.len() - 1] < end,
        "clock regression or expiration"
    );
    Ok(())
}
pub fn dispatch_clocks(domain: &str, d: &Value, consume_ack: &Value) -> Result<[u64; 4]> {
    require_keys(
        d,
        &["consume_ack", "submission", "submission_ack", "deadline"],
    )?;
    require_keys(&d["deadline"], &["read"])?;
    require!(
        d["consume_ack"] == consume_ack["at"],
        "consumption ACK differs from saved body"
    );
    Ok([
        clock(domain, &d["consume_ack"])?,
        clock(domain, &d["submission"])?,
        clock(domain, &d["submission_ack"])?,
        clock(domain, &d["deadline"]["read"])?,
    ])
}

// R3 records the dispatch clocks on the receipt. The first Execute log
// read is an additional observation inside this order, not a send time.
pub struct ReceiptTiming<'a> {
    pub domain: &'a str,
    pub window: (u64, u64),
    pub issue: [u64; 2],
    pub consumption: [u64; 2],
    pub execute_read: u64,
    pub receive_ack: u64,
}
impl ReceiptTiming<'_> {
    pub fn check(&self, revision: u64, body: &Value, cli_consume_ack: &Value) -> Result<u64> {
        let (start, end) = self.window;
        let [ack, send, committed, read] =
            dispatch_clocks(self.domain, &body["dispatch"], cli_consume_ack)?;
        require!(
            start.checked_add(WINDOW) == Some(end) && ack == self.consumption[1],
            "misbound consume ACK or receipt window"
        );
        let at = clock(self.domain, &body["check"]["at"])?;
        order(
            &[
                start,
                self.issue[0],
                self.issue[1],
                self.consumption[0],
                ack,
                send,
                committed,
                read,
                self.execute_read,
                at,
                self.receive_ack,
            ],
            end,
        )?;
        require!(
            matches!(revision, 3 | 5) && body["reason"] == "eligible",
            "wrong receipt gate"
        );
        Ok(read)
    }
}

pub fn elapsed(m: u64, first_complete: u64, last_begin: u64, times: [u64; 3]) -> Result<Value> {
    let [consumed, read, received] = times;
    require!(
        consumed <= read
            && read <= first_complete
            && first_complete < last_begin
            && last_begin <= received,
        "child not within RPC interval"
    );
    let l = last_begin - first_complete;
    let u = received - consumed;
    require!(
        l <= u && m > 0 && m < 8000 && l < (m + 1) * 1_000_000 && m * 1_000_000 <= received - read,
        "inconsistent worker time"
    );
    Ok(json!({"lower_ns":l,"upper_ns":u,"worker_ms":m,"from_deadline_read_ns":received-read}))
}

pub fn header(e: &Envelope) -> Value {
    json!({"schema_id":e.schema_id,"schema_digest":e.schema_digest,"payload_sha256":e.payload_sha256,"payload":descriptor(&e.payload_utf8_json)})
}
fn descriptor(b: &[u8]) -> Value {
    json!({"length":b.len(),"sha256":sha256(b)})
}
fn optional(row: &Value, col: &str, sha: &str, want: bool) -> Result<Vec<u8>> {
    if want {
        return db::authenticated(row, col, sha);
    }
    require!(
        row.get(col) == Some(&Value::Null) && row.get(sha) == Some(&Value::Null),
        "extraneous event bytes"
    );
    Ok(vec![])
}
struct Event {
    body: Value,
    payload: Vec<u8>,
    blob: Vec<u8>,
    check: u64,
    ack: u64,
}
pub fn fields(stage: &str, v: &Value) -> Result<()> {
    let mut fields = vec!["report", "task", "attempt", "pid", "check"];
    match stage {
        "issue" => fields.extend(["inputs", "window", "request"]),
        "receive" => fields.extend(["reason", "observed", "evidence", "dispatch"]),
        "decide" => fields.push("reason"),
        "consume" => {}
        _ => return Err("unknown delivery stage".into()),
    }
    require_keys(v, &fields)
}
pub fn identity(row: &Value, body: &Value, keys: &Value, pid: u32) -> Result<()> {
    for k in ["report", "task", "attempt"] {
        require!(
            !string(&keys[k])?.is_empty() && row[k] == keys[k] && body[k] == keys[k],
            "unbound event identity"
        );
    }
    require!(body["pid"] == pid, "event process differs");
    Ok(())
}
fn event(t: &Trial, l: &Life, db: &Snapshot, stage: &str, r: &Report) -> Result<Event> {
    let row = db.one(
        source::EVENTS,
        &json!({"life":1,"revision":l.revision,"stage":stage}),
    )?;
    require_keys(
        row,
        &[
            "life",
            "revision",
            "seq",
            "committed_by",
            "stage",
            "logged_at",
            "login",
            "body",
            "body_sha",
            "payload",
            "payload_sha",
            "blob",
            "blob_sha",
            "report",
            "task",
            "attempt",
            "cancel_id",
        ],
    )?;
    let body: Value = strict(&db::authenticated(row, "body", "body_sha")?)?;
    fields(stage, &body)?;
    let keys = json!({"report":l.id,"task":l.control.task_id,"attempt":l.control.attempt_id});
    identity(row, &body, &keys, r.birth.pid())?;
    let payload = optional(
        row,
        "payload",
        "payload_sha",
        matches!(stage, "issue" | "receive"),
    )?;
    let blob = optional(row, "blob", "blob_sha", stage == "receive")?;
    let status = r.json()?;
    let ack = ack(
        t,
        r,
        &status[if stage == "consume" {
            "consume_ack"
        } else {
            "commit_ack"
        }],
    )?;
    let check = clock(&t.plan.host.domain, &body["check"]["at"])?;
    require!(
        r.birth.before.ns <= check && check <= ack,
        "check outside process or after commit"
    );
    let mut profile = source::profile(l, db)?;
    profile["run"] = json!("delivery");
    profile["receiver"] = json!("receiver1");
    profile["publisher"] = json!("publisher1");
    let heads = coordinates(l.revision, t.plan.setup && stage == "decide", profile)?;
    require!(
        body["check"]
            == json!({"heads":heads,"generation":0,"at":body["check"]["at"],"files":true}),
        "unverified heads, files or generation"
    );
    Ok(Event {
        body,
        payload,
        blob,
        check,
        ack,
    })
}
fn check_request(t: &Trial, l: &Life, issued: &Event) -> Result<()> {
    let raw = worker_rpc::envelope(&t.contracts, TASK, issued.payload.clone())
        .map_err(worker_rpc::err)?;
    require!(
        issued.payload == serde_json::to_vec(&l.m["task"])?
            && issued.body["inputs"] == json!(l.dir.join("inputs")),
        "different issued task"
    );
    let mut request = json!({"material":l.m,"envelope":header(&raw)});
    for part in ["view", "intent", "control"] {
        let text = serde_json::to_string(&l.m[part])?;
        request[part] = json!({"bytes_utf8":text,"descriptor":descriptor(text.as_bytes())});
    }
    require!(issued.body["request"] == request, "changed issued material");
    Ok(())
}

pub fn span(candidate: &Value, claim: &Value) -> Result<String> {
    let text = string(&candidate["text"])?;
    for s in array(&candidate["claim_spans"])? {
        if s["claim_kind"] != "self_estimate"
            || s["communication_claim_id"] != claim["claim_id"]
            || s["grounded_evidence_event_ids"] != claim["evidence_event_ids"]
        {
            continue;
        }
        let from = usize::try_from(number(&s["start"])?)?;
        let to = usize::try_from(number(&s["end"])?)?;
        if from < to && to <= text.chars().count() {
            let selected = text.chars().skip(from).take(to - from).collect::<String>();
            if claim["content"] == selected && selected == CLAIM {
                return Ok(selected);
            }
        }
    }
    Err("no eligible grounded Unicode span".into())
}
pub fn proposed(observed: &Value, evidence: &Value, wrapper: &Value) -> Result<u64> {
    let r = &wrapper["worker_result"];
    require!(
        observed.get("rejection") == Some(&Value::Null)
            && r["status"] == "proposed"
            && r.get("error_code") == Some(&Value::Null)
            && evidence
                == &json!({"status":"proposed","record":r["record_id"],"error":null,
            "worker_elapsed_ms":r["elapsed_ms"],"reason":"eligible","rpc_rejection":null,
            "reconstructed_wrapper_sha256":sha256(&serde_json::to_vec(wrapper)?)}),
        "not an eligible received proposal"
    );
    number(&r["elapsed_ms"])
}
fn check_reply(t: &Trial, l: &Life, receive: &Event) -> Result<(Value, u64)> {
    let observed = &receive.body["observed"];
    let envelope = worker_rpc::envelope(&t.contracts, RESULT, receive.payload.clone())
        .map_err(worker_rpc::err)?;
    require!(
        observed
            == &json!({"envelope":header(&envelope),"candidate":descriptor(&receive.blob),"rejection":null}),
        "unbound received envelope"
    );
    let reply = Reply {
        envelope,
        candidate: Some(receive.blob.clone()),
        rejection: None,
    };
    response::verify(&t.contracts, &l.m["task"], &l.job, &l.control, &reply)
        .map_err(worker_rpc::err)?;
    let worker = l.job.fixed_rpc_outcome(
        &t.contracts,
        &l.control,
        &reply.envelope,
        reply.candidate.as_deref(),
    )?;
    require!(
        receive.payload == serde_json::to_vec(&worker["worker_result"])?
            && receive.blob == string(&worker["candidate_utf8_json"])?.as_bytes(),
        "changed reply bytes"
    );
    let m = proposed(observed, &receive.body["evidence"], &worker)?;
    let sentence = span(&worker["candidate"], &l.m["intent"]["selected_claims"][0])?;
    Ok((
        json!({"id":l.id,"source_episode":l.m["source_episode"],"actual_material":l.m,"worker":worker,"selected_span":sentence,"offered":true}),
        m,
    ))
}

pub fn blob(t: &mut Trial, l: &Life) -> Result<String> {
    let path = l.dir.join("blobs");
    let output:Value=t.event("decoder-blob",|_|{
        let names=system::entries(&path)?;
        require!(names.len()==1,"missing or extra output");
        let name=names.first().ok_or("missing output")?;
        let bytes=system::read_file(&path.join(name),8*MIB)?;
        Ok(json!({"path":path,"file":name,"raw":std::str::from_utf8(&bytes)?,"descriptor":descriptor(&bytes)}))
    })?;
    let raw = string(&output["raw"])?;
    require!(
        output
            == json!({"path":path,"file":format!("{}.json",rawhash(raw.as_bytes())),"raw":raw,"descriptor":descriptor(raw.as_bytes())}),
        "different output file"
    );
    Ok(raw.to_owned())
}

pub fn coordinates(revision: u64, advanced: bool, profile: Value) -> Result<Value> {
    require!(
        matches!(revision, 3 | 5) && profile["revision"] == revision,
        "unregistered coordinates"
    );
    let k = (revision - 1) / 2;
    let source = k + u64::from(advanced);
    Ok(
        json!({"profile":profile,"origin_revision":2*source+1,"origin_writer":source+1,
        "sim_ms":source*30000,"derived_revision":revision,"derived_writer":k,"derived_sim_ms":k*30000}),
    )
}
pub struct Delivery {
    pub dispatch: Report,
    pub trace: sampling::Trace,
    pub address: String,
    pub output: String,
}
fn mark(start: u64, end: u64, at: u64) -> Result<Value> {
    Ok(
        json!({"at_ns":at,"elapsed_ns":at.checked_sub(start).ok_or("regressed timestamp")?,
        "remaining_ns":end.saturating_sub(at),"expired":at>=end}),
    )
}
pub fn decision_timing(
    rev: u64,
    reason: &Value,
    range: (u64, u64),
    prior: u64,
    check: u64,
    ack: u64,
) -> Result<()> {
    require!(
        matches!(rev, 3 | 5) && reason == "offered" && range.0.checked_add(WINDOW) == Some(range.1),
        "not a timely offer"
    );
    order(&[range.0, prior, check, ack], range.1)
}
pub fn publication(t: &Trial, x: &slot::Edition, db: &Snapshot) -> Result<Value> {
    let l = &x.life;
    let rev = l.revision;
    let Some(r) = &x.issue else {
        return Ok(json!({"revision":rev,"issued":false}));
    };
    let issued = event(t, l, db, "issue", r)?;
    check_request(t, l, &issued)?;
    let domain = &t.plan.host.domain;
    let (start, end) = window(domain, &issued.body["window"])?;
    // Admission is based on issue.check. Both real deliveries additionally
    // require every ACK, including the final offer, in the original window.
    require!(r.birth.before.ns <= start, "window predates issue process");
    order(&[start, issued.check], end)?;
    let mut summary = json!({"revision":rev,"issued":true,"start_ns":start,"end_ns":end,
        "issue_check":mark(start,end,issued.check)?,"issue_ack":mark(start,end,issued.ack)?});
    if t.plan.setup {
        require!(
            x.delivery.is_none() && !x.heard,
            "setup consumed publication"
        );
        if let Some(decision) = &x.decision {
            let d = event(t, l, db, "decide", decision)?;
            require!(
                d.body["reason"] == "advanced"
                    && issued.ack <= d.check
                    && rev.div_ceil(2) * 30000 > number(&l.m["task"]["valid_until_sim_time_ms"])?,
                "incorrect source advance"
            );
            summary["decision"] = json!({"reason":"advanced","writer_changed":true,"logical_deadline_exceeded":true,"check":mark(start,end,d.check)?,"ack":mark(start,end,d.ack)?});
        }
        return Ok(summary);
    }
    let d = x.delivery.as_ref().ok_or("missing real delivery")?;
    let consume = event(t, l, db, "consume", &d.dispatch)?;
    let received = event(t, l, db, "receive", &d.dispatch)?;
    require!(
        received.blob == d.output.as_bytes() && d.trace.step.is_none(),
        "unexpected step or changed candidate file"
    );
    let (archive, m) = check_reply(t, l, &received)?;
    let row = db.one(
        source::CANDIDATES,
        &json!({"life":1,"id":l.id,"revision":rev,"sentence":CLAIM}),
    )?;
    require!(
        db::bytes(row, "candidate")? == serde_json::to_vec(&archive)?,
        "archive differs from response"
    );
    let execute = d.trace.observed_execute()?;
    let timing = ReceiptTiming {
        domain,
        window: (start, end),
        issue: [issued.check, issued.ack],
        consumption: [consume.check, consume.ack],
        execute_read: execute,
        receive_ack: received.ack,
    };
    let consumed = d.dispatch.json()?["consume_ack"].clone();
    let read = timing.check(rev, &received.body, &consumed)?;
    let [_, submit, submit_ack, _] =
        dispatch_clocks(domain, &received.body["dispatch"], &consumed)?;
    let (first, last) = d.trace.bounds()?;
    summary["child"] = d.trace.summary()?;
    summary["runtime"] = elapsed(m, first, last, [consume.ack, read, received.check])?;
    let decided = event(
        t,
        l,
        db,
        "decide",
        x.decision.as_ref().ok_or("undecided publication")?,
    )?;
    decision_timing(
        rev,
        &decided.body["reason"],
        (start, end),
        received.ack,
        decided.check,
        decided.ack,
    )?;
    for (name, at) in [
        ("consume_check", consume.check),
        ("consume_ack", consume.ack),
        ("submission", submit),
        ("submission_ack", submit_ack),
        ("deadline_read", read),
        ("execute_log_read", execute),
        ("receive_check", received.check),
        ("receive_ack", received.ack),
        ("decide_check", decided.check),
        ("decide_ack", decided.ack),
    ] {
        summary[name] = mark(start, end, at)?;
    }
    summary["decision"] = json!("offered");
    Ok(summary)
}
