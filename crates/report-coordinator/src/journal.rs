//! All transitions serialize by registered life, then both head rows. Each
//! statement after lock_life has a fresh READ COMMITTED snapshot.
use super::*;
use clock::{Dispatch, Notification, Sample, Timeline, Window};
use contract::{Observation, Offer, Review, logical, request, text, unchanged};
use postgres::{IsolationLevel, Transaction};
use std::path::Path;
pub(super) mod body;
mod policy;
use policy::{History, Policy};

pub(super) struct Session<'a> {
    pub db: Client,
    pub c: &'a Contracts,
}

pub(super) struct Locked<'a> {
    tx: Transaction<'a>,
    c: &'a Contracts,
    heads: Value,
    source: Authorized,
    pub issue: Option<Value>,
    pub consume: Option<Value>,
    pub cancel: Option<Value>,
    pub decision: Option<Value>,
    pub receive: Option<Value>,
    pub cancel_rpc: Option<Value>,
    received: Option<Observation>,
    outbox: Option<Envelope>,
    review: Option<Review>,
    history: History,
    heard: bool,
}

fn valid_identity(profile: &Value, m: &Value) -> bool {
    let t = &m["task"];
    let state = &t["state"];
    let identity = &t["identity"];
    profile["agent"] == identity["agent_id"]
        && profile["run"] == identity["run_id"]
        && profile["derived"] == identity["branch_id"]
        && profile["revision"] == state["state_revision"]
        && profile["derived_writer"] == state["writer_epoch"]
        && profile["origin"] != profile["derived"]
        && m["intent"]["recipient_refs"] == json!([profile["receiver"]])
        && t["embodiment_epoch"] == 1
        && t["goal_epoch"] == 1
        && t["cancellation_generation"] == 0
        && t["budget_ms"] == 8000
        && t["max_candidates"] == 1
}

impl Session<'_> {
    pub fn lock(&mut self, expected: Option<&str>) -> Result<Locked<'_>> {
        let mut tx = self
            .db
            .build_transaction()
            .isolation_level(IsolationLevel::ReadCommitted)
            .start()?;
        tx.batch_execute("SET LOCAL synchronous_commit=on; SET LOCAL lock_timeout='5s'; SET LOCAL statement_timeout='10s'")?;
        let life: i64 = tx
            .query_one("SELECT emo_delivery.lock_life()", &[])?
            .try_get(0)?;
        let heads: Value = serde_json::from_str(
            tx.query_one("SELECT emo_delivery.coordinates()", &[])?
                .try_get(0)?,
        )?;
        let profile = &heads["profile"];
        let rev = profile["revision"].as_i64().ok_or("missing revision")?;
        let source = Authorized::load(&mut tx, rev, self.c)?;
        let m = source.material();
        if !valid_identity(profile, m)
            || profile["life"] != life
            || expected.is_some_and(|id| id != m["id"])
        {
            return Err("report or enrollment differs".into());
        }
        let mut state = Locked {
            tx,
            c: self.c,
            heads,
            source,
            issue: None,
            consume: None,
            cancel: None,
            decision: None,
            receive: None,
            cancel_rpc: None,
            received: None,
            outbox: None,
            review: None,
            history: History::default(),
            heard: false,
        };
        state.replay()?;
        Ok(state)
    }
}

impl Locked<'_> {
    fn policy(&self) -> Policy<'_> {
        Policy {
            profile: &self.heads["profile"],
            material: self.material(),
            cancellation: self.cancel.as_ref(),
            consumed: self.consume.is_some(),
            receipt: self.receive.as_ref(),
            decided: self.decision.is_some(),
        }
    }

    pub fn material(&self) -> &Value {
        self.source.material()
    }

    pub fn status(&self) -> Value {
        let m = self.material();
        json!({"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED",
          "id":m["id"],"task_id":m["task"]["task_id"],"attempt_id":m["task"]["attempt_id"],
          "revision":m["task"]["state"]["state_revision"],"issued":self.issue.is_some(),
          "consumed":self.consume.is_some(),"observation":self.receive.as_ref().map(|r|&r["reason"]),
          "decision":self.decision.as_ref().map(|d|&d["reason"]),"heard":self.heard,
          "cancellation":self.cancel.as_ref().map(|b|&b["generation"]),
          "cancel_rpc":self.cancel_rpc.as_ref().map(|b|&b["acknowledged"])})
    }

    pub fn commit(self) -> Result<Value> {
        let mut status = self.status();
        self.tx.commit()?;
        status["commit_ack"] = json!({"pid":std::process::id(),"at":Sample::read().ok(),
            "utc_ns":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|t|t.as_nanos().to_string())});
        Ok(status)
    }

    fn replay(&mut self) -> Result<()> {
        let rows = self.tx.query(
            "SELECT stage,body,payload,blob,report,task,attempt,cancel_id,
             login=session_user AND body_sha=sha256(body) AND payload_sha IS NOT DISTINCT FROM sha256(payload)
             AND blob_sha IS NOT DISTINCT FROM sha256(blob)
           FROM emo_delivery.my_events ORDER BY seq",
            &[],
        )?;
        let m = self.material().clone();
        let mut history = History::default();
        for row in rows {
            let stage: &str = row.try_get(0)?;
            let raw: &[u8] = row.try_get(1)?;
            let b = body::decode(stage, raw)?;
            let payload: Option<Vec<u8>> = row.try_get(2)?;
            let blob: Option<Vec<u8>> = row.try_get(3)?;
            if !row.try_get::<_, bool>(8)?
                || b["report"] != m["id"]
                || b["task"] != m["task"]["task_id"]
                || b["attempt"] != m["task"]["attempt_id"]
                || b["report"] != row.try_get::<_, &str>(4)?
                || b["task"] != row.try_get::<_, &str>(5)?
                || b["attempt"] != row.try_get::<_, &str>(6)?
                || b["cancel_id"] != json!(row.try_get::<_, Option<&str>>(7)?)
                || (stage != "issue" && self.issue.is_none())
            {
                return Err("inconsistent journal identity or bytes".into());
            }
            if stage != "receive" {
                history.replay(&self.policy(), stage, &b, None)?;
            }
            match stage {
                "issue" => {
                    let (fields, envelope) = request(self.c, &m)?;
                    if b["request"] != fields
                        || payload.as_ref() != Some(&envelope.payload_utf8_json)
                        || !Path::new(text(&b, "inputs")?).is_absolute()
                    {
                        return Err("outbox differs from authorized material".into());
                    }
                    self.outbox = Some(Envelope {
                        payload_utf8_json: payload.ok_or("missing task bytes")?,
                        ..envelope
                    });
                    self.issue = Some(b);
                }
                "consume" if self.decision.is_none() && self.cancel.is_none() => {
                    self.consume = Some(b);
                }
                "cancel" => {
                    check_cancel(
                        text(&b, "cancel_id")?,
                        b["generation"].as_u64().ok_or("missing generation")?,
                    )?;
                    self.cancel = Some(b);
                }
                "cancel_rpc" if self.cancel.is_some() => {
                    let fence = self.cancel.as_ref().ok_or("missing cancellation")?;
                    match b["acknowledged"].as_bool() {
                        Some(true) => check_ack(self.issued()?, fence, &b["ack"])?,
                        Some(false) if b["reason"].is_string() => {}
                        _ => return Err("invalid cancellation response".into()),
                    }
                    self.cancel_rpc = Some(b);
                }
                "receive" if self.consume.is_some() => {
                    let observed = Observation {
                        info: b["observed"].clone(),
                        payload,
                        blob,
                    };
                    let review = observed.review(self.c, &self.source)?;
                    history.replay(&self.policy(), stage, &b, Some(review.reason))?;
                    if b["evidence"] != review.evidence {
                        return Err(
                            "stored receipt disposition differs from original evidence".into()
                        );
                    }
                    self.review = Some(review);
                    self.received = Some(observed);
                    self.receive = Some(b);
                }
                "decide" => self.decision = Some(b),
                _ => return Err("out of order delivery event".into()),
            }
        }
        self.history = history;
        let saved = self.tx.query_opt(
            "SELECT candidate,sentence,heard,recipient,id,revision,received_revision FROM emo_delivery.my_archive",
            &[],
        )?;
        if self
            .decision
            .as_ref()
            .is_some_and(|d| d["reason"] == "offered")
        {
            let offer = self.offer()?;
            let row = saved.ok_or("missing offer")?;
            let bytes: Vec<u8> = row.try_get(0)?;
            let span: Option<String> = row.try_get(1)?;
            let heard: Option<String> = row.try_get(2)?;
            let receiver: Option<String> = row.try_get(3)?;
            let rev: i64 = row.try_get(5)?;
            let received: Option<i64> = row.try_get(6)?;
            if m["id"] != row.try_get::<_, &str>(4)?
                || m["task"]["state"]["state_revision"] != rev
                || received.is_some() != heard.is_some()
                || received
                    .is_some_and(|r| r < rev || Some(r) > self.heads["origin_revision"].as_i64())
                || bytes != serde_json::to_vec(&offer.archive)?
                || span.as_ref() != Some(&offer.sentence)
                || heard.is_some() != receiver.is_some()
                || heard.as_ref().is_some_and(|v| v != &offer.sentence)
                || receiver.is_some_and(|v| v != self.heads["profile"]["receiver"])
            {
                return Err("archive or private reception contradicts decision".into());
            }
            self.source.verify_saved(self.c, bytes, span)?;
            self.heard = heard.is_some();
        } else if saved.is_some() {
            return Err("unexpected offer without accepted decision".into());
        }
        Ok(())
    }

    fn offer(&self) -> Result<&Offer> {
        self.review
            .as_ref()
            .and_then(|r| r.offer.as_ref())
            .ok_or_else(|| "missing eligible span".into())
    }

    fn issued(&self) -> Result<&Value> {
        self.issue
            .as_ref()
            .ok_or_else(|| "no committed request".into())
    }

    fn inputs(&self) -> Result<&Path> {
        Ok(Path::new(text(self.issued()?, "inputs")?))
    }
    fn check(&self) -> Result<Value> {
        Ok(
            json!({"heads":self.heads,"files":unchanged(self.inputs()?,self.material()),
           "generation":self.cancel.as_ref().map_or(json!(0),|v|v["generation"].clone()),
           "at":Sample::read().ok()}),
        )
    }

    fn append(
        &mut self,
        stage: &str,
        mut body: Value,
        payload: Option<&[u8]>,
        blob: Option<&[u8]>,
    ) -> Result<Value> {
        let m = self.material();
        body["report"] = m["id"].clone();
        body["task"] = m["task"]["task_id"].clone();
        body["attempt"] = m["task"]["attempt_id"].clone();
        body["pid"] = json!(std::process::id());
        let (archive, sentence) = if stage == "decide" && body["reason"] == "offered" {
            let offer = self.offer()?;
            (
                Some(serde_json::to_vec(&offer.archive)?),
                Some(offer.sentence.clone()),
            )
        } else {
            (None, None)
        };
        self.tx.query_one(
            "SELECT emo_delivery.append_event($1,$2,$3,$4,$5,$6)",
            &[
                &stage,
                &body::encode(stage, &body)?,
                &payload,
                &blob,
                &archive,
                &sentence,
            ],
        )?;
        Ok(body)
    }

    pub fn issue(&mut self, inputs: &Path, window: Window) -> Result<()> {
        if self.cancel.is_some() {
            return Err("cannot reissue cancelled request".into());
        }
        let inputs = inputs.canonicalize()?;
        if !unchanged(&inputs, self.material()) {
            return Err("prepared inputs differ".into());
        }
        if self.issue.is_some() {
            if self.inputs()? != inputs {
                return Err("different distribution directory".into());
            }
            return Ok(());
        }
        let (fields, envelope) = request(self.c, self.material())?;
        self.issue = Some(json!({"window":window,"inputs":inputs,"request":fields}));
        let check = self.check()?;
        if let Some(reason) = self.policy().gate(&mut window.timeline(), &check)? {
            return Err(reason.into());
        }
        let mut b = self.issued()?.clone();
        b["check"] = check;
        self.issue = Some(self.append("issue", b, Some(&envelope.payload_utf8_json), None)?);
        Ok(())
    }

    pub fn consume(&mut self) -> Result<bool> {
        self.issued()?;
        if self.consume.is_some() || self.decision.is_some() {
            return Ok(false);
        }
        let check = self.check()?;
        if let Some(reason) = self
            .policy()
            .gate(&mut self.history.latest()?.clone(), &check)?
        {
            return Err(reason.into());
        }
        self.consume = Some(self.append("consume", json!({"check":check}), None, None)?);
        Ok(true)
    }

    /// Called only by the dispatch owner after the consume COMMIT returned.
    pub fn submission(&self) -> Result<(Timeline, Value, Result<Submission>)> {
        self.consume.as_ref().ok_or("no consumption")?;
        let check = self.check()?;
        let consumed = self.history.consumed()?.clone();
        let submission = self.prepare_submission(&check);
        Ok((consumed, check, submission))
    }

    fn prepare_submission(&self, check: &Value) -> Result<Submission> {
        if self.receive.is_some() || self.decision.is_some() {
            return Err("closed request".into());
        }
        if let Some(r) = self
            .policy()
            .gate(&mut self.history.latest()?.clone(), check)?
        {
            return Err(r.into());
        }
        let raw = self.outbox.clone().ok_or("missing committed outbox")?;
        let control = serde_json::from_value(self.material()["control"].clone())?;
        Ok(Submission {
            input: self.inputs()?.to_owned(),
            request: raw,
            control,
        })
    }

    pub fn record(&mut self, observation: Observation, dispatch: &Dispatch) -> Result<()> {
        if self.consume.is_none() {
            return Err("delivery not committed".into());
        }
        if let Some(old) = &self.received {
            if old.info != observation.info
                || old.payload != observation.payload
                || old.blob != observation.blob
            {
                return Err("different bytes for completed receipt".into());
            }
            return Ok(());
        }
        let review = observation.review(self.c, &self.source)?;
        let check = self.check()?;
        let reason = self.policy().receipt_reason(
            &mut self.history.latest()?.clone(),
            self.history.consumed()?,
            dispatch,
            review.reason,
            &check,
        )?;
        let b = json!({"observed":observation.info,"reason":reason,"evidence":review.evidence,"check":check,"dispatch":dispatch});
        self.receive = Some(self.append(
            "receive",
            b,
            observation.payload.as_deref(),
            observation.blob.as_deref(),
        )?);
        self.received = Some(observation);
        self.review = Some(review);
        Ok(())
    }

    pub fn decide(&mut self, recovery: bool) -> Result<()> {
        if self.decision.is_some() {
            return Ok(());
        }
        if self.receive.is_none() && !recovery {
            return Err("no durable receipt".into());
        }
        let check = self.check()?;
        let Some(reason) = self
            .policy()
            .decision_reason(&mut self.history.latest()?.clone(), &check)?
        else {
            return Ok(());
        };
        self.tx.batch_execute("SAVEPOINT tentative")?;
        let mut decision =
            self.append("decide", json!({"reason":reason,"check":check}), None, None)?;
        if reason == "offered" {
            // Offer and decision are still tentative. Authority is locked,
            // files and the original clock can still change during the SQL.
            let last = self.check()?;
            if let Some(why) =
                self.policy()
                    .rollback_reason(&mut self.history.latest()?.clone(), &check, &last)?
            {
                self.tx.batch_execute("ROLLBACK TO SAVEPOINT tentative")?;
                decision = self.append(
                    "decide",
                    json!({"reason":why,"check":last,"tentative":check}),
                    None,
                    None,
                )?;
            }
        }
        self.decision = Some(decision);
        Ok(())
    }

    pub fn cancel(
        &mut self,
        id: &str,
        generation: u64,
    ) -> Result<Option<(Cancellation, Timeline)>> {
        check_cancel(id, generation)?;
        self.issued()?;
        if let Some(old) = &self.cancel {
            if old["cancel_id"] != id || old["generation"] != generation {
                return Err("cancellation conflict".into());
            }
            return Ok(None);
        }
        let check = self.check()?;
        let mut prior = self.history.latest()?.clone();
        self.policy().gate(&mut prior, &check)?;
        self.cancel = Some(self.append(
            "cancel",
            json!({"cancel_id":id,"generation":generation,"check":check}),
            None,
            None,
        )?);
        let issue = self.issued()?;
        let original = |name: &str| -> Result<Vec<u8>> {
            Ok(text(&issue["request"][name], "bytes_utf8")?
                .as_bytes()
                .to_vec())
        };
        let task = self.outbox.as_ref().ok_or("missing committed outbox")?;
        Ok(Some((
            Cancellation {
                input: self.inputs()?.to_owned(),
                files_match: check["files"] == true,
                target: CancelTarget {
                    task: task.payload_utf8_json.clone(),
                    view: original("view")?,
                    intent: original("intent")?,
                    control: original("control")?,
                    id: id.to_owned(),
                    generation,
                },
            },
            prior,
        )))
    }

    pub fn cancel_ack(&mut self, reply: Result<Value>, notification: &Notification) -> Result<()> {
        let issue = self.issued()?;
        let fence = self.cancel.as_ref().ok_or("missing cancellation")?;
        let checked = reply.and_then(|ack| {
            notification.replay(self.history.cancelled()?, true)?;
            check_ack(issue, fence, &ack)?;
            Ok(ack)
        });
        let b = match checked {
            Ok(v) => json!({"acknowledged":true,"ack":v,"notification":notification}),
            Err(e) => {
                json!({"acknowledged":false,"reason":e.to_string(),"notification":notification})
            }
        };
        self.cancel_rpc = Some(self.append("cancel_rpc", b, None, None)?);
        Ok(())
    }
}

pub(super) fn check_ack(issue: &Value, fence: &Value, ack: &Value) -> Result<()> {
    if !matches!(ack["disposition"].as_u64(), Some(1..=3))
        || text(ack, "worker_boot_id")?.is_empty()
        || *ack
            != json!({"request_id":fence["cancel_id"],"task_id":issue["task"],
            "attempt_id":issue["attempt"],"cancellation_generation":fence["generation"],
            "disposition":ack["disposition"],"worker_boot_id":ack["worker_boot_id"]})
    {
        return Err("cancel acknowledgment mismatch".into());
    }
    Ok(())
}

fn check_cancel(id: &str, generation: u64) -> Result<()> {
    if id.len() > 128
        || !id.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        || !(1..=9_007_199_254_740_991).contains(&generation)
    {
        return Err("invalid cancellation identity or generation".into());
    }
    Ok(())
}
