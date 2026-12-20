//! Reconcile settled CLI projections with raw owner records, including
//! hidden binary state, the actual world receipt and the one-pass proof.
use super::*;
use db::{authenticated, bytes};

const FRAMES: &str = "emo_store.core_frames";
const HEADS: &str = "emo_store.agent_heads";
const INPUTS: &str = "emo_store.input_journal";
const APPLIED: &str = "emo_store.applied_inputs";
const MESSAGES: &str = "emo_store.outbound_messages";
const CLAIMS: &str = "emo_store.dispatch_claims";
const RECEIPTS: &str = "emo_store.dispatch_receipts";
const REGISTER: &str = "emo_reference_world.registers";
const WORLD: &str = "emo_reference_world.receipts";
pub const EVENTS: &str = "emo_delivery.events";
pub const CANDIDATES: &str = "emo_episode.candidates";
pub const HEARD: &str = "emo_episode.receptions";
const RECORDS: &str = "emo_episode.records";
const VIEWS: &str = "emo_episode.views";
const INGEST_SEQ: &str = "emo_store.input_journal_ingest_seq_seq";
const EVENT_SEQ: &str = "emo_delivery.events_seq_seq";

fn body(sequence: u64) -> Value {
    json!({"sequence":sequence,"energy":900-sequence})
}

fn utc(s: &str) -> Result<String> {
    let base = s.strip_suffix("+00:00").ok_or("not UTC")?;
    let (sec, sub) = base.split_once('.').unwrap_or((base, ""));
    require!(
        sec.len() == 19 && sub.len() <= 6 && sub.bytes().all(|c| c.is_ascii_digit()),
        "PG UTC precision"
    );
    Ok(format!("{sec}.{sub:0<6}Z"))
}
fn sequence(db: &Snapshot, name: &str, n: u64) -> Result<()> {
    let row = db.one(name, &json!({}))?;
    require_keys(row, &["last_value", "is_called", "log_cnt"])?;
    require!(
        row["last_value"] == n.max(1)
            && row["is_called"] == (n > 0)
            && number(&row["log_cnt"])? <= 32,
        "unexpected sequence"
    );
    Ok(())
}
pub fn event_count(db: &Snapshot, n: u64) -> Result<()> {
    db.count(EVENTS, n as usize)?;
    sequence(db, EVENT_SEQ, n)?;
    let mut transactions = BTreeSet::new();
    for seq in 1..=n {
        let life = if seq <= 4 { 1 } else { 2 };
        let stage = ["issue", "consume", "receive", "decide"][(seq as usize - 1) % 4];
        let row = db.one(EVENTS, &json!({"life":life,"stage":stage,"seq":seq}))?;
        let xid = string(&row["committed_by"])?.parse::<u64>()?;
        require!(
            xid > 0
                && transactions.insert(xid)
                && row["login"] == format!("publisher{life}")
                && row.get("cancel_id") == Some(&Value::Null),
            "delivery transaction or cancellation"
        );
        utc(string(&row["logged_at"])?)?;
    }
    Ok(())
}
pub fn baseline(t: &Trial, db: &Snapshot, lives: &[Life; 2]) -> Result<()> {
    let counts = [
        (HEADS, 4),
        (FRAMES, 20),
        (INPUTS, 8),
        (APPLIED, 8),
        (MESSAGES, 4),
        (CLAIMS, 4),
        (RECEIPTS, 4),
        (WORLD, 4),
        (REGISTER, 2),
        (RECORDS, 8),
        (VIEWS, 4),
        ("emo_delivery.enrollment", 2),
        ("emo_episode.lives", 2),
        ("emo_rpc.bindings", 2),
        ("emo_store.schema_versions", 2),
    ];
    for (name, rows) in &db.rows {
        if name.ends_with("_seq") {
            let n = match name.as_str() {
                INGEST_SEQ | "emo_episode.records_ord_seq" => 8,
                "emo_episode.lives_life_seq" => 2,
                _ => 0,
            };
            sequence(db, name, n)?;
        } else if let Some((_, n)) = counts.iter().find(|(k, _)| *k == name) {
            db.count(name, *n)?;
        } else {
            require!(rows.is_empty(), "unexpected activity before issue");
        }
    }
    for (i, sql) in ["0001_state_store", "0002_enqueue_admission"]
        .iter()
        .enumerate()
    {
        let row = db.one("emo_store.schema_versions", &json!({"version":i+1}))?;
        let digest = &t.plan.objects[&format!("crates/persistence/migrations/{sql}.sql")].sha256;
        require!(
            row["sql_digest"] == format!("\\x{}", &digest[7..]),
            "raw schema migration mismatch"
        );
    }
    event_count(db, 0)?;
    for l in lives {
        check_branch(l, db, None)?;
        check_workspace(l, db)?;
        db.one("emo_episode.lives",&json!({"life":l.n,"agent":l.agent,"branch":"life","run":"delivery",
            "actor":format!("actor{}",l.n),"publisher":l.publisher,"speaker":format!("speaker{}",l.n),"receiver":l.receiver}))?;
        db.one(
            "emo_rpc.bindings",
            &json!({"login":l.worker,"leaf":l.leaf,"agent":l.agent,"branch":l.branch}),
        )?;
        let enrollment = db.one("emo_delivery.enrollment", &json!({"life":l.n}))?;
        require!(*enrollment == profile(l, db)?, "enrollment mismatch");
    }
    Ok(())
}
pub fn profile(l: &Life, db: &Snapshot) -> Result<Value> {
    let frame = |branch: &str| -> Result<String> {
        let row = db.one(
            FRAMES,
            &json!({"agent_id":l.agent,"branch_id":branch,"revision":5}),
        )?;
        Ok(rawhash(&authenticated(row, "state_bytes", "state_digest")?))
    };
    Ok(
        json!({"life":l.n,"revision":5,"agent":l.agent,"origin":"life","derived":l.branch,
        "origin_writer":3,"derived_writer":2,"origin_sha":frame("life")?,"derived_sha":frame(&l.branch)?,
        "worker":l.worker,"leaf":l.leaf}),
    )
}

fn check_branch(l: &Life, db: &Snapshot, advanced: Option<&Value>) -> Result<()> {
    let visits = if advanced.is_some() { 3 } else { 2 };
    let agent = &l.agent;
    db.one(HEADS,&json!({"agent_id":agent,"branch_id":"life","latest_frame":2*visits+1,"state_revision":2*visits+1,"writer_epoch":1+visits}))?;
    db.one(
        REGISTER,
        &json!({"agent":agent,"branch":"life","sequence":visits,"energy":900-visits}),
    )?;
    let mut previous = Value::Null;
    let mut weights = Value::Null;
    for rev in 1..=2 * visits + 1 {
        let index = rev / 2;
        let credits = (rev - 1) / 2;
        let selected = rev % 2 == 0;
        let req = format!("visit.{index}");
        let (phase, commit) = match rev {
            1 => ("initial", "reference.init".to_owned()),
            _ if selected => ("selected", format!("select.{req}")),
            _ => ("settled", format!("settle.{req}")),
        };
        let row=db.one(FRAMES,&json!({"agent_id":agent,"branch_id":"life","revision":rev,"writer_epoch":index+1,"commit_id":commit}))?;
        let raw = authenticated(row, "state_bytes", "state_digest")?;
        let mut state = parse_bounded_json(&raw)?;
        require_keys(
            &state,
            &[
                "format",
                "mode",
                "agent",
                "branch",
                "revision",
                "sim_ms",
                "phase",
                "request",
                "input_ids",
                "previous_frame_sha256",
                "trace",
                "state_summary",
                "observation",
                "open",
                "core_sha256",
                "core_postcard_hex",
            ],
        )?;
        let core = state
            .as_object_mut()
            .and_then(|m| m.remove("core_postcard_hex"))
            .ok_or("missing postcard state")?;
        require!(
            state["core_sha256"] == rawhash(&db::unhex(string(&core)?)?)
                && state["format"] == "emo.reference-run.v2"
                && state["mode"] == "REFERENCE_ONLY"
                && state["agent"] == *agent
                && state["branch"] == "life"
                && state["phase"] == phase
                && state["request"] == json!((rev > 1).then_some(&req))
                && state["revision"] == rev
                && state["sim_ms"] == index * 30000
                && state["previous_frame_sha256"] == previous
                && state["observation"] == body(credits),
            "source frame or predecessor"
        );
        let ledger = &state["state_summary"]["value_state"];
        if rev == 1 {
            weights = ledger["learned_weights"].clone();
        }
        require!(
            array(&weights)?.len() == 8
                && ledger["learned_weights"] == weights
                && ledger["weight_update_count"] == 0
                && ledger["total_unique_credited_outcomes"] == credits
                && ledger["confirmed_outcome_count_since_update"] == credits
                && ledger["axis_evidence_counts"] == json!([credits, 0, 0, 0, 0, 0, 0, 0])
                && ledger["last_commit_sim_ms"] == index * 30000,
            "credit or learning mismatch"
        );
        previous = json!(rawhash(&raw));
        let mut inputs = vec![];
        if rev > 1 {
            let kind = if selected { "scene" } else { "result" };
            let event = format!("{kind}.{req}");
            let input=db.one(INPUTS,&json!({"agent_id":agent,"branch_id":"life","record_id":event,
                "world_id":"reference-world","world_epoch":1,"world_boot_id":"fixture-v1","source_id":kind,"source_boot_id":"stream-v1",
                "source_seq":credits,"ingest_seq":(l.n-1)*4+rev-1}))?;
            utc(string(&input["received_at"])?)?;
            let payload = authenticated(input, "payload", "digest")?;
            let v = parse_bounded_json(&payload)?;
            require!(state["input_ids"] == json!([event]), "wrong applied input");
            db.one(APPLIED,&json!({"agent_id":agent,"branch_id":"life","record_id":event,"revision":rev,"position":0}))?;
            if selected {
                require!(
                    v == body(credits) && state["trace"]["choice"]["selected"] == "avoid-loss",
                    "wrong scene or selection"
                );
                action(db, l, index, &state["open"])?;
            } else {
                let receipt=db.one(RECEIPTS,&json!({"agent_id":agent,"branch_id":"life","message_id":format!("action.{req}")}))?;
                require!(
                    payload == bytes(receipt, "evidence")?,
                    "receipt not applied exactly"
                );
            }
            inputs.push(json!({"id":event,"sha256":rawhash(&payload),"value":v}));
        } else {
            require!(state["input_ids"] == json!([]), "genesis inputs");
        }
        if !selected {
            let value = match rev {
                1 => &l.init,
                7 => advanced.ok_or("no visit.3")?,
                _ => &l.visits[(index - 1) as usize].step,
            };
            require!(
                state["trace"].is_null()
                    && state["open"].is_null()
                    && *value
                        == json!({"commit_id":commit,"frame_sha256":previous,
                "snapshot":state,"inputs":inputs,"dispatch_at_read_time":null}),
                "reference-run projection differs from PG"
            );
        }
    }
    Ok(())
}

fn action(db: &Snapshot, l: &Life, index: u64, open: &Value) -> Result<()> {
    let agent = &l.agent;
    let id = format!("action.visit.{index}");
    let req = format!("visit.{index}");
    require!(
        *open
            == json!({"agent":agent,"branch":"life","request":req,"message_id":id,"revision":2*index,"sim_ms":30000*index,
        "observation":body(index-1),"selected":"avoid-loss"}),
        "outbound intent"
    );
    let row = db.one(
        MESSAGES,
        &json!({"agent_id":agent,"branch_id":"life","message_id":id,"revision":2*index}),
    )?;
    let raw = authenticated(row, "payload", "digest")?;
    require!(parse_bounded_json(&raw)? == *open, "outbound raw mismatch");
    let claim = db.one(
        CLAIMS,
        &json!({"agent_id":agent,"branch_id":"life","message_id":id,"claimed_epoch":index+1}),
    )?;
    let receipt = db.one(
        RECEIPTS,
        &json!({"agent_id":agent,"branch_id":"life","message_id":id,"confirmed_epoch":index+1}),
    )?;
    utc(string(&claim["claimed_at"])?)?;
    utc(string(&receipt["recorded_at"])?)?;
    let world = db.one(
        WORLD,
        &json!({"agent":agent,"branch":"life","action_id":id,"sequence":index}),
    )?;
    let evidence = authenticated(world, "evidence", "digest")?;
    require!(
        bytes(receipt, "evidence")? == evidence
            && parse_bounded_json(&evidence)?
                == json!({"intent":open,"intent_sha256":rawhash(&raw),"after":body(index)}),
        "world effect mismatch"
    );
    Ok(())
}

fn check_workspace(l: &Life, db: &Snapshot) -> Result<()> {
    db.one(HEADS,&json!({"agent_id":l.agent,"branch_id":l.branch,"latest_frame":5,"state_revision":5,"writer_epoch":2}))?;
    let mut parent = Value::Null;
    for revision in 1_usize..=5 {
        let writer = if revision <= 3 { 1 } else { 2 };
        let row = db.one(
            FRAMES,
            &json!({"agent_id":l.agent,"branch_id":l.branch,"revision":revision,
            "writer_epoch":writer,"commit_id":format!("workspace.{revision}")}),
        )?;
        let frame = parse_bounded_json(&authenticated(row, "state_bytes", "state_digest")?)?;
        require_keys(
            &frame,
            &[
                "body_ref",
                "embodiment_epoch",
                "format",
                "profile",
                "source",
                "parent",
                "calibration",
                "dt_ms",
                "source_input_count",
                "new_source_credits",
                "episodes",
                "pending",
                "passes",
                "blobs",
                "feedback",
                "recommendation",
            ],
        )?;
        let source = db.one(
            FRAMES,
            &json!({"agent_id":l.agent,"branch_id":"life","revision":revision}),
        )?;
        let origin = authenticated(source, "state_bytes", "state_digest")?;
        let v = parse_bounded_json(&origin)?;
        let index = revision / 2;
        let receipt = if revision == 3 || revision == 5 {
            l.visits[index - 1].step["inputs"][0]["value"].clone()
        } else {
            Value::Null
        };
        let expected = json!({"agent":l.agent,"branch":"life","revision":revision,"sim_ms":v["sim_ms"],"phase":v["phase"],
            "body":v["observation"],"open":v["open"],"previous_frame_sha256":v["previous_frame_sha256"],
            "frame_sha256":rawhash(&origin),"inputs":v["input_ids"],"receipt":receipt,"credits":(revision-1)/2});
        require!(
            frame["source"] == expected
                && frame["parent"] == parent
                && frame["format"] == REFERENCE
                && frame["profile"] == "OnePass"
                && frame["embodiment_epoch"] == 0
                && frame["source_input_count"] == usize::from(revision != 1)
                && frame["new_source_credits"] == usize::from(!receipt.is_null())
                && frame["dt_ms"] == if revision.is_multiple_of(2) { 30000 } else { 0 }
                && array(&frame["episodes"])?.len() == (revision - 1) / 2
                && frame.get("calibration") == Some(&Value::Null)
                && array(&frame["passes"])?.len() == 1
                && frame["passes"][0]["index"] == 1
                && frame["passes"][0]["sim_ms"] == v["sim_ms"],
            "wrong one-pass source or history"
        );
        for (digest, value) in frame["blobs"].as_object().ok_or("no workspace blobs")? {
            require!(hash(value)? == *digest, "workspace blob mismatch");
        }
        parent = json!(hash(&frame)?);
        if !receipt.is_null() {
            let visit = &l.visits[index - 1];
            require!(
                visit.derived
                    == json!({"derived_branch":l.branch,"frame_digest":parent,"frame":frame}),
                "workspace projection mismatch"
            );
            capture(l, db, index as u64, &frame, &receipt, &visit.captured)?;
        }
    }
    Ok(())
}

fn estimate(frame: &Value, l: &Life, index: u64, receipt: &Value) -> Result<(Value, Value)> {
    let origin = &frame["source"]["frame_sha256"];
    let pass = &frame["passes"][0];
    let consumers = array(&pass["uses"])?
        .iter()
        .filter(|u| u["consumer"] == "self_model")
        .collect::<Vec<_>>();
    let [use_] = consumers.as_slice() else {
        return Err("missing unique self use".into());
    };
    let blobs = &frame["blobs"];
    let output = &blobs[string(&use_["output_ref"])?];
    require!(
        use_["input_slots"] == json!([0, 1])
            && output["accepted_action"] == receipt["intent"]["message_id"]
            && output["observed_energy_change"] == -1
            && output["receipt_frame"] == *origin
            && output["observed_sequence"] == index,
        "self model evidence mismatch"
    );
    let mut inputs = vec![];
    let mut slots = vec![];
    let rev = index * 2 + 1;
    let ms = index * 30000;
    for (slot, (kind, val)) in [
        ("body", json!({"body":receipt["after"],"source":origin})),
        ("receipt", json!({"receipt":receipt,"source":origin})),
    ]
    .iter()
    .enumerate()
    {
        let s = &pass["slots"][slot];
        require!(
            s["id"] == slot
                && s["kind"] == *kind
                && s["provenance"] == "observed"
                && s["source_revision"] == rev
                && s["source_time_ms"] == ms
                && s["confidence_milli"] == 1000
                && array(&s["available_to"])?.contains(&json!("self_model"))
                && s["content_ref"] == hash(val)?
                && blobs[string(&s["content_ref"])?] == *val,
            "consumed slot mismatch"
        );
        inputs.push(json!({"slot":s,"value":val}));
        slots.push(json!([slot, s["content_ref"]]));
    }
    let mut local = vec![];
    require!(
        array(&use_["local_refs"])?.len() == 1,
        "wrong pre-action self prediction count"
    );
    for id in array(&use_["local_refs"])? {
        let value = blobs.get(string(id)?).ok_or("unresolved local input")?;
        require!(
            value["intent"] == receipt["intent"]
                && value["source_frame"] == frame["source"]["previous_frame_sha256"]
                && value["body_ref"] == frame["body_ref"]
                && value["embodiment_epoch"] == 0
                && output["selection_frame"] == value["source_frame"]
                && output["extra_evidence_credit"] == false,
            "different pre-action model or duplicated credit"
        );
        local.push(json!({"sha256":id,"content":value}));
    }
    let proof = &blobs[string(&use_["input_digest"])?];
    require!(
        *proof
            == json!({"implementation":REFERENCE,"pass":1,"consumer":"self_model","slots":slots,"local_refs":use_["local_refs"]}),
        "unbound workspace input proof"
    );
    let payload = json!({"derived_branch":l.branch,"workspace_frame":hash(frame)?,"pass":1,"use":use_,
        "slots":inputs,"local_inputs":local,"input_proof":proof,"output":output});
    let source = json!({"agent_id":l.agent,"branch_id":l.branch,"state_revision":rev,"writer_epoch":index,
       "model_bundle_id":"reference.workspace.numeric.v1","config_digest":format!("sha256:{}",hash(&json!([REFERENCE,"OnePass",null]))?)});
    let workspace = format!("workspace.{}", hash(&json!([origin, l.branch, pass]))?);
    let model = format!("self.{}", hash(&json!([origin, use_]))?);
    let evidence = json!([format!("result.visit.{index}")]);
    let items = json!([
        {"feature_id":"own_energy","estimate":900-index,"confidence":1.0,"observed_at_sim_time_ms":ms,"source_kind":"body",
            "memory_evidence_ids":[],"epistemic_status":"self_estimate"},
        {"feature_id":"own_action_energy_change","estimate":-1,"confidence":1.0,"observed_at_sim_time_ms":ms,
            "source_kind":"action_feedback","memory_evidence_ids":evidence,"epistemic_status":"self_estimate"}
    ]);
    let view = json!({"verbal_report_view_id":format!("view.{}",hash(&json!([source,workspace,model,items,evidence]))?),
       "source_state":source,"created_sim_time_ms":ms,"items":items,"selected_memory_evidence_ids":evidence,
       "source_workspace_id":workspace,"source_self_model_id":model,"report_scope":"limited_language_summary",
       "full_internal_log_access":false,"observer_annotation_access":false,"subjective_truth_access":false});
    Ok((payload, view))
}

fn capture(
    l: &Life,
    db: &Snapshot,
    index: u64,
    frame: &Value,
    receipt: &Value,
    captured: &Value,
) -> Result<()> {
    let rev = 2 * index + 1;
    let ms = index * 30000;
    let result = format!("result.visit.{index}");
    let src = db.one(
        INPUTS,
        &json!({"agent_id":l.agent,"branch_id":"life","record_id":result}),
    )?;
    let raw = authenticated(src, "payload", "digest")?;
    let observed = json!({"input_id":result,"bytes_utf8":std::str::from_utf8(&raw)?,"input_sha256":sha256(&raw),"applied_at":rev,"message_id":receipt["intent"]["message_id"]});
    let (inferred, view) = estimate(frame, l, index, receipt)?;
    let mut ids = vec![];
    let origin = &frame["source"]["frame_sha256"];
    for (kind, schema, producer, source, payload) in [
        (
            "observed",
            "reference-run.receipt.v1",
            "reference-run:apply",
            result.as_str(),
            &observed,
        ),
        (
            "inferred",
            REFERENCE,
            "self_model",
            string(&inferred["use"]["output_ref"])?,
            &inferred,
        ),
    ] {
        let id = format!(
            "ep.{}",
            hash(&json!([l.agent, "life", "delivery", schema, source, kind]))?
        );
        let ord = (l.n - 1) * 4 + (index - 1) * 2 + ids.len() as u64 + 1;
        let row=db.one(RECORDS,&json!({"life":l.n,"origin":rev,"available":rev,"kind":kind,"cue":result,"id":id,"ord":ord}))?;
        utc(string(&row["recorded_at"])?)?;
        let stored = authenticated(row, "entry", "digest")?;
        let entry: Value = strict(&stored)?;
        let facts = json!({"before":receipt["intent"]["observation"],"after":receipt["after"],"selected":"avoid-loss","credit_record":format!("outcome.visit.{index}")});
        require!(
            entry
                == json!({"profile":"reference.episode.v1","scope":[l.agent,"life","delivery"],"id":id,"cue":result,
            "kind":kind,"source_revision":rev,"source_ms":ms,"frame_sha256":origin,"available_revision":rev,
            "available_ms":ms,"available_frame":origin,"source":{"producer":producer,"schema":schema,"id":source,
                "codec":"canonical-json","schema_digest":null,"sha256":sha256(&serde_json::to_vec(payload)?),"payload":payload},
            "facts":(kind=="observed").then_some(facts),"claim":null,"interpretation":(kind=="inferred").then_some(&inferred["output"]),
            "earlier_episode":ids.first()}),
            "episode source mismatch"
        );
        ids.push(id);
    }
    let received_at = utc(string(&src["received_at"])?)?;
    let prepared: Value = strict(&bytes(
        db.one(VIEWS, &json!({"life":l.n,"revision":rev}))?,
        "data",
    )?)?;
    require!(
        *captured == json!({"at":rev,"source":rev,"ids":ids})
            && prepared
                == json!({"view":view,"origin":ids[0],"source_event":result,"source_revision":rev,"as_of_ms":ms,"game_tick":index,
           "agent":l.agent,"branch":"life","run":"delivery","received_at":received_at}),
        "capture or stored view mismatch"
    );
    if rev == 5 {
        require!(
            l.m["view"] == view
                && l.m["source_episode"] == ids[0]
                && l.m["task"]["clock"]["received_at"] == received_at,
            "unbound report material"
        );
    }
    Ok(())
}

// Each allowed row is matched below by key and value. Every other row
// (including sequence state and unrelated lives) must survive byte-for-byte.
pub fn changes(
    base: &Snapshot,
    current: &Snapshot,
    lives: &[Life; 2],
    step: Option<&Value>,
    events: u64,
    heard: bool,
) -> Result<()> {
    let advanced = step.is_some();
    let count = u64::from(advanced);
    let candidate = usize::from(events >= 4);
    require!(
        (advanced && matches!(events, 7 | 8) && heard) || (!advanced && events == 4),
        "invalid observation point"
    );
    event_count(current, events)?;
    current.count(CANDIDATES, candidate)?;
    current.count(HEARD, usize::from(heard))?;
    for (name, old) in &base.rows {
        let data = current.rows(name)?;
        match name.as_str() {
            EVENTS | CANDIDATES | HEARD | EVENT_SEQ => {}
            INGEST_SEQ if advanced => sequence(current, name, 8 + 2 * count)?,
            HEADS | REGISTER if advanced => {
                require!(data.len() == old.len(), "extra mutable rows");
                for row in old {
                    let updated = match name.as_str() {
                        HEADS => row["agent_id"] == "resident2" && row["branch_id"] == "life",
                        _ => row["agent"] == "resident2" && row["branch"] == "life",
                    };
                    require!(
                        updated || data.contains(row),
                        "wrong register or writer advanced"
                    );
                }
            }
            FRAMES | INPUTS | APPLIED | MESSAGES | CLAIMS | RECEIPTS | WORLD if advanced => {
                let extra = if matches!(name.as_str(), FRAMES | INPUTS | APPLIED) {
                    2
                } else {
                    1
                };
                require!(
                    data.len() == old.len() + extra && old.iter().all(|r| data.contains(r)),
                    "unexpected history edits"
                );
            }
            _ => require!(data == old, "unrelated business effect"),
        }
    }
    if advanced {
        check_branch(&lives[1], current, step)?;
    }
    Ok(())
}
// The only allowed change between two adjacent receipts, e.g. hearing
// A or recovering B, is the specific appended row and its sequence.
pub fn appended(before: &Snapshot, after: &Snapshot, key: &str) -> Result<()> {
    for (k, old) in &before.rows {
        let now = after.rows(k)?;
        if k == key {
            require!(
                now.len() == old.len() + 1 && old.iter().all(|r| now.contains(r)),
                "non-append or duplicate effect"
            );
        } else if !(key == EVENTS && k == EVENT_SEQ) {
            require!(now == old, "unrelated effect at boundary");
        }
    }
    Ok(())
}
pub fn restart(before: &Snapshot, after: &Snapshot, setup: bool) -> Result<()> {
    event_count(before, if setup { 0 } else { 7 })?;
    before.count(CANDIDATES, usize::from(!setup))?;
    before.count(HEARD, usize::from(!setup))?;
    require!(before == after, "PG restart changed stored facts");
    Ok(())
}
