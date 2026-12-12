use crate::Result;
use emo_contracts::{Contracts, sha256};
use emo_workspace_core::{
    Frame, Profile,
    repository::Repository,
    source::{Source, load},
};
use persistence::Scope;
use postgres::{Client, Transaction};
use reference_run::Run;
use serde_json::{Value, json};
const OBS: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/DiscreteObservation";
const REFLECTION: &str = "urn:emotion-ai:payloads:2026-12-08-v2#/$defs/ReflectionOutput";
const ROOM_POLICY: &[u8] =
    b"reference.episode.room.v1:one enrolled speaker;deliver to its registered resident";
struct Origin<'a> {
    schema: &'a str,
    producer: &'a str,
    id: &'a str,
    data: Value,
}
struct Proposition {
    kind: &'static str,
    facts: Value,
    claim: Value,
    interpretation: Value,
}
impl Proposition {
    fn facts(data: Value) -> Self {
        Self {
            kind: "observed",
            facts: data,
            claim: Value::Null,
            interpretation: Value::Null,
        }
    }
    fn interpretation(kind: &'static str, data: Value) -> Self {
        Self {
            kind,
            facts: Value::Null,
            claim: Value::Null,
            interpretation: data,
        }
    }
}
struct Writer<'a, 'c> {
    tx: &'a mut Transaction<'c>,
    life: i64,
    run: &'a str,
    contracts: &'a Contracts,
    origin: &'a Source,
    available: Source,
    ids: Vec<String>,
}
impl Writer<'_, '_> {
    fn put(
        &mut self,
        cue: &str,
        source: Origin,
        prop: Proposition,
        earlier: Option<&str>,
    ) -> Result<String> {
        let s = self.origin;
        let id = format!(
            "ep.{}",
            &sha256(&serde_json::to_vec(&(
                &s.agent,
                &s.branch,
                self.run,
                source.schema,
                source.id,
                prop.kind
            ))?)[7..]
        );
        let old = self.tx.query_opt(
            "SELECT entry FROM emo_episode.records WHERE life=$1 AND id=$2",
            &[&self.life, &id],
        )?;
        let old = old
            .map(|row| serde_json::from_slice::<Value>(&row.get::<_, Vec<u8>>(0)))
            .transpose()?;
        let (available, ms, frame) = if let Some(ref entry) = old {
            (
                entry["available_revision"].clone(),
                entry["available_ms"].clone(),
                entry["available_frame"].clone(),
            )
        } else {
            (
                json!(self.available.revision),
                json!(self.available.sim_ms),
                json!(self.available.frame_sha256),
            )
        };
        let schema_digest = if matches!(source.schema, OBS | REFLECTION) {
            Some(self.contracts.schema_digest(source.schema)?)
        } else {
            None
        };
        let entry = json!({"profile":"reference.episode.v1","scope":[s.agent,s.branch,self.run],"id":id,"cue":cue,"kind":prop.kind,
    "source_revision":s.revision,"source_ms":s.sim_ms,"frame_sha256":s.frame_sha256,"available_revision":available,"available_ms":ms,"available_frame":frame,
    "source":{"producer":source.producer,"schema":source.schema,"id":source.id,"codec":"canonical-json","schema_digest":schema_digest,"sha256":sha256(&serde_json::to_vec(&source.data)?),"payload":source.data},
    "facts":prop.facts,"claim":prop.claim,"interpretation":prop.interpretation,"earlier_episode":earlier});
        if let Some(prior) = old {
            if prior != entry {
                return Err("same source identity has different historical content".into());
            }
        } else {
            self.tx.execute("INSERT INTO emo_episode.records(life,id,available,origin,kind,cue,entry) VALUES($1,$2,$3,$4,$5,$6,$7)",
      &[&self.life,&id,&i64::try_from(self.available.revision)?,&i64::try_from(s.revision)?,&prop.kind,&cue,&serde_json::to_vec(&entry)?])?;
        }
        self.ids.push(id.clone());
        Ok(id)
    }
    fn chat(&mut self, contracts: &Contracts, rev: i64) -> Result<()> {
        let s = self.origin;
        let messages = self.tx.query("SELECT event_id,sender::text,frame_sha,sim_ms,heard_at,utterance,stream_seq FROM emo_episode.chat WHERE life=$1 AND revision=$2 ORDER BY event_id",&[&self.life,&rev])?;
        for r in messages {
            let id: String = r.get(0);
            let sender: String = r.get(1);
            let t: i64 = r.get(3);
            if r.get::<_, String>(2) != s.frame_sha256 || t != i64::try_from(s.sim_ms)? {
                return Err("hearing coordinates differ from actual delivered frame".into());
            }
            let claim = json!({"claim_id":format!("claim.{}",&sha256(id.as_bytes())[7..]),"speaker_ref":sender,"utterance":r.get::<_,String>(5),"verification_status":"unverified","heard_event_id":id});
            let heard = json!({"schema_version":2,"kind":"discrete_observation","record_id":id,"identity":{"agent_id":s.agent,"branch_id":s.branch,"run_id":self.run},
     "source":{"source_id":sender,"source_boot_id":format!("room.{}",self.life),"source_seq":r.get::<_,i64>(6)},
     "clock":{"world_id":"reference.energy","world_epoch":1,"world_boot_id":format!("room.{}",self.life),"game_tick":s.body.sequence,"world_sim_time_ms":s.sim_ms,"core_step":rev,"sim_time_ms":s.sim_ms,"received_at":r.get::<_,String>(4)},
     "payload":{"type":"public_chat","claim":claim},"perception_policy_digest":sha256(ROOM_POLICY),"observation_evidence_ids":[]});
            contracts.validate_record(OBS, &serde_json::to_vec(&heard)?)?;
            let observed = self.put(
                &id,
                Origin {
                    schema: OBS,
                    producer: &sender,
                    id: &id,
                    data: heard.clone(),
                },
                Proposition::facts(
                    json!({"heard_event_id":id,"speaker":sender,"channel":"public_chat"}),
                ),
                None,
            )?;
            self.put(
                &id,
                Origin {
                    schema: OBS,
                    producer: &sender,
                    id: &id,
                    data: heard,
                },
                Proposition {
                    kind: "asserted",
                    facts: Value::Null,
                    claim,
                    interpretation: Value::Null,
                },
                Some(&observed),
            )?;
        }
        Ok(())
    }
}
pub fn capture(
    db: &mut Client,
    url: &str,
    scope: Scope,
    run_id: &str,
    rev: i64,
    actions: &[String],
) -> Result<Value> {
    let mut run = Run::connect(url)?;
    let origin = load(&mut run, scope, rev.try_into()?)?;
    let mut repo = Repository::connect(url)?;
    let inspected = repo.inspect(scope, Profile::OnePass, None, origin.revision)?;
    let frame: Frame = serde_json::from_value(inspected["frame"].clone())?;
    let view = repo.report(scope, Profile::OnePass, None, origin.revision)?;
    let core = run.inspect(scope, Some(rev))?;
    let ledger = run.outcome_evidence(scope, rev)?;
    if actions.len() > 2
        || actions.len()
            != actions
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
    {
        return Err("requires distinct reference actions".into());
    }
    let imagined = actions
        .iter()
        .map(|a| run.imagine_action(scope, rev, a))
        .collect::<Result<Vec<_>>>()?;
    let contracts = Contracts::new()?;
    contracts.validate_verbal_report_view(&serde_json::to_vec(&view)?)?;
    let mut tx = db.transaction()?;
    let life: i64 = tx
        .query_one(
            "SELECT life FROM emo_episode.lives WHERE agent=$1 AND branch=$2 AND run=$3",
            &[&scope.agent_id, &scope.branch_id, &run_id],
        )?
        .get(0);
    tx.query_one("SELECT pg_advisory_xact_lock($1)", &[&life])?;
    // Source verification above is read-only. Mark the first real admission against the current head.
    tx.batch_execute("LOCK TABLE emo_store.core_frames IN SHARE MODE")?;
    let current: i64 = tx
        .query_one(
            "SELECT max(revision) FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2",
            &[&scope.agent_id, &scope.branch_id],
        )?
        .get(0);
    let available = if current == rev {
        origin.clone()
    } else {
        load(&mut run, scope, current.try_into()?)?
    };
    let mut w = Writer {
        tx: &mut tx,
        life,
        run: run_id,
        contracts: &contracts,
        origin: &origin,
        available,
        ids: vec![],
    };
    w.chat(&contracts, rev)?;
    for sim in imagined {
        let key = format!(
            "{}.{}",
            origin.frame_sha256,
            sim["assumed_action"].as_str().ok_or("missing action")?
        );
        w.put(
            &origin.frame_sha256,
            Origin {
                schema: "reference.alternative.v1",
                producer: "reference-run:imagine_action",
                id: &key,
                data: sim.clone(),
            },
            Proposition::interpretation("simulated", sim),
            None,
        )?;
    }
    if let Some(receipt) = &origin.receipt {
        let [event] = origin.inputs.as_slice() else {
            return Err("ambiguous applied results".into());
        };
        let entries = ledger["journal"]
            .as_array()
            .ok_or("missing credit journal")?;
        let entry = entries
            .iter()
            .find(|v| v["record"]["record_id"] == *event)
            .ok_or("missing actual journal entry")?;
        let applied = &core["inputs"][0];
        let row=w.tx.query_one("SELECT i.payload,encode(i.digest,'hex') FROM emo_store.input_journal i JOIN emo_store.applied_inputs a USING(agent_id,branch_id,record_id) JOIN emo_store.dispatch_receipts r ON (i.agent_id,i.branch_id,r.message_id)=(r.agent_id,r.branch_id,$5) WHERE (i.agent_id,i.branch_id,i.record_id,a.revision)=($1,$2,$3,$4) AND r.evidence=i.payload",&[&scope.agent_id,&scope.branch_id,event,&rev,&receipt.intent.message_id])?;
        let bytes: Vec<u8> = row.get(0);
        if sha256(&bytes) != format!("sha256:{}", row.get::<_, String>(1))
            || serde_json::from_slice::<Value>(&bytes)? != applied["value"]
        {
            return Err("unresolved receipt".into());
        }
        let raw = json!({"input_id":event,"bytes_utf8":std::str::from_utf8(&bytes)?,"input_sha256":sha256(&bytes),"applied_at":rev,"message_id":receipt.intent.message_id});
        let observed=w.put(event,Origin{schema:"reference-run.receipt.v1",producer:"reference-run:apply",id:event,data:raw},
    Proposition::facts(json!({"before":receipt.intent.observation,"after":receipt.after,"selected":receipt.intent.selected,"credit_record":entry["record"]["outcome_id"]})),None)?;
        let pass = frame.passes.last().ok_or("missing real workspace pass")?;
        // The publisher has no Core access. Bind the opaque workspace and
        // writer coordinates here, while the replayed commit is available.
        let branch = inspected["derived_branch"]
            .as_str()
            .ok_or("missing derived branch")?;
        let writer:i64=w.tx.query_one("SELECT writer_epoch FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2 AND revision=$3",
            &[&scope.agent_id,&branch,&rev])?.get(0);
        let workspace = emo_workspace_core::hash(&(&origin.frame_sha256, branch, pass))?;
        if frame.passes.len() != 1
            || pass.index != 1
            || frame.profile != Profile::OnePass
            || frame.calibration.is_some()
            || view["source_workspace_id"] != format!("workspace.{workspace}")
            || view["source_state"]["writer_epoch"] != writer
        {
            return Err("unbound one-pass publication".into());
        }
        let use_ = pass
            .uses
            .iter()
            .find(|u| u.consumer == "self_model")
            .ok_or("missing self use")?;
        let consumed = pass
            .slots
            .iter()
            .filter(|s| use_.input_slots.contains(&s.id))
            .collect::<Vec<_>>();
        let output = frame
            .blobs
            .get(&use_.output_ref)
            .ok_or("unresolved self output")?;
        let inputs=consumed.iter().map(|s|Ok(json!({"slot":s,"value":frame.blobs.get(&s.content_ref).ok_or("unresolved input slot")?}))).collect::<Result<Vec<_>>>()?;
        let local=use_.local_refs.iter().map(|id| Ok(json!({"sha256":id,"content":frame.blobs.get(id).ok_or("unresolved local input")?}))).collect::<Result<Vec<_>>>()?;
        let input_proof = frame
            .blobs
            .get(&use_.input_digest)
            .ok_or("unresolved input digest")?;
        let used = json!({"derived_branch":inspected["derived_branch"],"workspace_frame":inspected["frame_digest"],"pass":pass.index,"use":use_,"slots":inputs,"local_inputs":local,"input_proof":input_proof,"output":output});
        w.put(
            event,
            Origin {
                schema: "emo.workspace-reference.v1",
                producer: "self_model",
                id: &use_.output_ref,
                data: used,
            },
            Proposition::interpretation("inferred", output.clone()),
            Some(&observed),
        )?;
        let old = w.tx.query_opt(
            "SELECT data FROM emo_episode.views WHERE life=$1 AND revision=$2",
            &[&life, &rev],
        )?;
        let prepared = serde_json::to_vec(
            &json!({"view":view,"origin":observed,"source_event":event,"source_revision":rev,"as_of_ms":origin.sim_ms,"game_tick":origin.body.sequence,"agent":origin.agent,"branch":origin.branch,"run":run_id,"received_at":w.tx.query_one("SELECT to_char(received_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id=$2 AND record_id=$3",&[&scope.agent_id,&scope.branch_id,event])?.get::<_,String>(0)}),
        )?;
        match old {
            Some(r) if r.get::<_, Vec<u8>>(0) != prepared => return Err("view conflict".into()),
            None if rev != current => {}
            None => {
                w.tx.execute(
                    "INSERT INTO emo_episode.views VALUES($1,$2,$3)",
                    &[&life, &rev, &prepared],
                )?;
            }
            _ => {}
        }
    }
    let completed = w.tx.query(
        "SELECT j.job,j.record_id,j.evidence,j.expected_digest,o.output_bytes,o.produced_by::text
       FROM emo_reflection.jobs j JOIN emo_reflection.outputs o USING(job)
       WHERE (j.agent_id,j.branch_id,j.run_id,j.review_revision)=($1,$2,$3,$4) ORDER BY j.job",
        &[&scope.agent_id, &scope.branch_id, &run_id, &rev],
    )?;
    for row in completed {
        let job: String = row.get(0);
        let event: String = row.get(1);
        let evidence: Vec<u8> = row.get(2);
        let bytes: Vec<u8> = row.get(4);
        if sha256(&bytes) != row.get::<_, String>(3) || sha256(&evidence) != format!("sha256:{job}")
        {
            return Err("reflection source digest differs".into());
        }
        let source: Value = serde_json::from_slice(&evidence)?;
        if source["review_frame_sha256"] != origin.frame_sha256 || source["event_id"] != event {
            return Err("reflection anchor differs".into());
        }
        let historical = source["source_revision"]
            .as_i64()
            .ok_or("invalid reflection source")?;
        let target: String = w.tx.query_one(
           "SELECT id FROM emo_episode.records WHERE life=$1 AND cue=$2 AND origin=$3 AND kind='observed'",
           &[&life,&event,&historical])?.get(0);
        let output = contracts.validate_record(REFLECTION, &bytes)?;
        let data = json!({
            "original_utf8":std::str::from_utf8(&bytes)?, "sha256":sha256(&bytes),
            "source_event":event, "job":job
        });
        w.put(
            &event,
            Origin {
                schema: REFLECTION,
                producer: &row.get::<_, String>(5),
                id: &job,
                data,
            },
            Proposition::interpretation("reflected", output),
            Some(&target),
        )?;
    }
    let delivered = w.tx.query(
        "SELECT c.id,c.candidate,c.sentence,t.heard,t.recipient::text FROM emo_episode.candidates c
        JOIN emo_episode.receptions t USING(life,id) WHERE c.life=$1 AND t.revision=$2",
        &[&life, &rev],
    )?;
    for row in delivered {
        let id: String = row.get(0);
        let worker: Value = serde_json::from_slice(&row.get::<_, Vec<u8>>(1))?;
        let sentence: String = row.get(2);
        let recipient: String = row.get(4);
        if row.get::<_, String>(3) != sentence || worker["selected_span"] != sentence {
            return Err("unbound report reception".into());
        }
        let data = json!({
            "recipient":recipient, "heard":sentence,"receipt_revision":rev,
            "worker_result_digest":sha256(&serde_json::to_vec(&worker["worker"])?),
            "model":worker["worker"]["lineage"]["model_sha256"],
            "view":worker["worker"]["lineage"]["view_sha256"], "input_source":worker["source_episode"]
        });
        let facts = json!({"issued_self_report":sentence,"receiver":recipient,"epistemic_status":"self_estimate"});
        w.put(
            &id,
            Origin {
                schema: "reference.private-report-reception.v1",
                producer: &recipient,
                id: &id,
                data,
            },
            Proposition::facts(facts),
            worker["source_episode"].as_str(),
        )?;
    }
    let result = json!({"at":current,"source":rev,"ids":w.ids});
    tx.commit()?;
    Ok(result)
}
