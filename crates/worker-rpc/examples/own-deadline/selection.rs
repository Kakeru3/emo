//! Transition from an actual coordinator decision to one local anchor. Only
//! the coordinator sees the PG frame bytes, verifies them and selects from R.
//! This service never supplies a candidate ranking or updates R.
use super::*;
use input::{Cut, Intake, id, sample};
use originals::{Captured, document, identity, raw, source, stored};

struct Frame {
    id: String,
    writer: u64,
    committed: u64,
    reread: u64,
}

impl Frame {
    fn parse(v: &Value, writer: Option<u64>, from: u64, until: u64) -> Result<Self> {
        let digest = text(&v["sha256"])?;
        require(
            digest.len() == 71
                && digest.starts_with("sha256:")
                && digest[7..]
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "state digest",
        )?;
        let frame = Self {
            id: id(&v["commit_id"])?,
            writer: number(&v["writer"])?,
            committed: v["committed_ns"].as_u64().ok_or("missing success")?,
            reread: v["read_ns"].as_u64().ok_or("missing reread")?,
        };
        require(
            Some(frame.writer) == writer
                && from <= frame.committed
                && frame.committed <= frame.reread
                && frame.reread <= until,
            "frame writer or chronology",
        )?;
        Ok(frame)
    }
}

// Identifiers are bound to this scope, successful read of R and decision P.
// They exist only on the branch that actually proposed consumption.
fn operation(i: &Intake, r: &Value, p: u64) -> Result<g::Operation> {
    let index = json!([i.scope.run, r["commit_id"], r["sha256"], p.to_string()]);
    let digest = sha256(index.to_string().as_bytes());
    let suffix = &digest[7..];
    Ok(g::Operation {
        message_id: format!("message.{suffix}"),
        record_id: format!("intent.{suffix}"),
        action_id: format!("action.{suffix}"),
        step_id: format!("step.{suffix}"),
        parent_intent_id: format!("parent.{suffix}"),
        goal_ref: id(&i.cfg["goal"])?,
    })
}

fn anchor(i: &Intake, input: &[u8], base: &Frame, p: u64, op: &g::Operation) -> Result<g::Stored> {
    let mut row = g::Row {
        binding: i.binding.clone(),
        operation: op.clone(),
        model: id(&i.cfg["model"])?,
        config_digest: text(&i.cfg["config"])?.into(),
        selected_ns: p,
        input_sha256: sha256(input),
        applied_revision: 1,
        id: base.id.clone(),
        parent: None,
        revision: 1,
        step: 0,
        sim_ms: 0,
        committed_ns: Some(base.committed),
        kind: g::Kind::Anchor,
        status: g::Status::Selected,
        state: Vec::new(),
        outbox: None,
    };
    row.state = serde_json::to_vec(&row.state_value())?;
    let original = serde_json::to_vec(&row.record_value())?;
    let head = g::Head {
        id: row.id.clone(),
        revision: row.revision,
        digest: sha256(&original),
    };
    Ok(g::Stored {
        head,
        row,
        original,
    })
}

enum Branch {
    Meal(Box<b::Selected>),
    Passive(Box<b::ObservationOnly>),
}

pub(super) struct Chosen {
    branch: Branch,
    base: Frame,
    p: u64,
    outbox: Value,
}

impl Captured {
    fn intent(&self, i: &Intake, a: &g::Operation, base: &Frame) -> Result<Value> {
        let s = &i.scope;
        let f = self.own.facts.as_ref().ok_or("missing own body")?;
        Ok(json!({
            "schema_version":2,"kind":"action_intent","record_id":a.record_id,
            "identity":identity(s),"source":source(&s.coordinator,1),
            "action_id":a.action_id,"step_id":a.step_id,
            "parent_intent_id":a.parent_intent_id,"goal_ref":a.goal_ref,
            "state":{"agent_id":s.agent.agent_id,"branch_id":s.agent.branch_id,
                "state_revision":1,"writer_epoch":base.writer,
                "model_bundle_id":i.cfg["model"],"config_digest":i.cfg["config"]},
            "clock":self.clock,"embodiment_epoch":s.fence.embodiment_epoch,"goal_epoch":s.fence.goal_epoch,
            "lease_duration_ms":300,"not_before_game_tick":19,"expires_game_tick":99,"command_ttl_ms":4000,
            "command":{"type":"consume","item_ref":f.item,"quantity":1},
            "preconditions":[{"resource_type":"body","resource_id":s.body,"revision":f.body_revision},
                {"resource_type":"inventory","resource_id":f.inventory,"revision":f.inventory_revision},
                {"resource_type":"goal","resource_id":f.goal,"revision":f.goal_revision}],
            "retry_policy":"reconcile_before_retry"
        }))
    }

    pub fn select(self, c: &Contracts, i: &mut Intake, v: &Value) -> Result<(Chosen, Value)> {
        fields(v, "p r meal")?;
        let cut = i.cut(&v["p"], 19)?;
        let r = &v["r"];
        fields(r, "writer commit_id sha256 committed_ns read_ns")?;
        let base = Frame::parse(
            r,
            i.scope.fence.writer_epoch,
            self.capture.sample().at.high_ns,
            cut.ns,
        )?;
        if !v["meal"].as_bool().ok_or("decision")? {
            let passive = gateway(self.capture.observation_only(
                &cut.rows,
                &cut.boundary,
                &cut.reading,
            ))?;
            let reply = json!({"sample":sample(passive.sample()),"bound_ns":null,"anchor":null,"outbox":null});
            return Ok((
                Chosen {
                    branch: Branch::Passive(Box::new(passive)),
                    base,
                    p: cut.ns,
                    outbox: Value::Null,
                },
                reply,
            ));
        }
        let operation = operation(i, r, cut.ns)?;
        let bytes = serde_json::to_vec(&self.intent(i, &operation, &base)?)?;
        let (_, a) = document(c, g::INTENT, &bytes)?;
        let local = anchor(i, &self.input, &base, cut.ns, &operation)?;
        let mut selection = g::Selection {
            binding: i.binding.clone(),
            operation: operation.clone(),
            base: local.head.clone(),
            model: local.row.model.clone(),
            config_digest: local.row.config_digest.clone(),
            chosen_ns: cut.ns,
            intent_source: i.cursor(&i.scope.coordinator, 1),
            received_at: text(&self.clock["received_at"])?.into(),
            own: self.own,
            input_id: id(&i.cfg["j"])?,
            input: self.input,
            not_before: 19,
            expires: 99,
            ttl_ms: 4000,
            plan: g::Plan {
                intent: hex::decode(text(&a["wire"])?)?,
                press: Vec::new(),
                release: Vec::new(),
            },
        };
        require(
            selection.input == serde_json::to_vec(&selection.input_value())?,
            "local input bytes",
        )?;
        selection.plan.press = serde_json::to_vec(&selection.marker_value(false))?;
        selection.plan.release = serde_json::to_vec(&selection.marker_value(true))?;
        let outbox = json!({"message_id":operation.message_id,"a":a,
            "press":raw(&selection.plan.press)?,"release":raw(&selection.plan.release)?});
        let choice = t::Choice {
            scope: i.scope.clone(),
            at: cut.boundary.at,
            cut: cut.boundary.cut,
            record_id: operation.record_id,
            action_id: operation.action_id,
            step_id: operation.step_id,
            parent_intent_id: operation.parent_intent_id,
            goal_ref: Some(operation.goal_ref),
            source_seq: 1,
            revision: local.head.revision,
            model: local.row.model.clone(),
            config_digest: local.row.config_digest.clone(),
            world_sim_time_ms: number(&self.clock["world_sim_time_ms"])?,
            core_step: local.row.step,
            sim_time_ms: local.row.sim_ms,
            received_at: selection.received_at.clone(),
            wire_sha256: sha256(&selection.plan.intent),
        };
        let at = b::AtSelection {
            rows: &cut.rows,
            boundary: &cut.boundary,
            reading: &cut.reading,
            limit_ns: None,
        };
        let selected = gateway(self.capture.select(c, at, &choice, selection, local))?;
        let g = selected.gateway();
        let reply = json!({"sample":sample(selected.selection_sample()),
            "bound_ns":g.hard_limit_ns().to_string(),"anchor":raw(&g.head().original)?,
            "outbox":outbox});
        Ok((
            Chosen {
                branch: Branch::Meal(Box::new(selected)),
                base,
                p: cut.ns,
                outbox,
            },
            reply,
        ))
    }
}

fn terminal(
    selected: b::Selected,
    c: &Contracts,
    d: &Cut,
    frame: &Frame,
    r: &Value,
) -> Result<Value> {
    let plan = stored(c, &r["payload"])?;
    require(
        r["payload"]["message_id"] == r["message_id"]
            && selected.gateway().phase() == g::Phase::Selected,
        "unclaimed message or gateway phase",
    )?;
    let read = b::PendingRead {
        writer_epoch: frame.writer,
        commit_id: &frame.id,
        parent_id: text(&r["parent"])?,
        revision: number(&r["revision"])?,
        step: number(&r["step"])?,
        committed_ns: frame.committed,
        read_ns: frame.reread,
        message_id: text(&r["message_id"])?,
        plan: &plan,
        pending: r["pending"].as_bool().ok_or("pending")?,
        claims: number(&r["claims"])?,
    };
    let e = gateway(selected.unclaimed(c, &d.rows, &d.boundary, &d.reading, Some(read)))?;
    let end = e.deadlines;
    let span = e.span.ok_or("missing span")?;
    require(
        end.bound_ns == end.tick_end_ns
            && span.last_upper == Some(98)
            && e.sample.periodic.game_time == 39
            && end.other_ns.is_none(),
        "deadline profile",
    )?;
    Ok(json!({"sample":sample(&e.sample),"checked":{
        "phase":"Selected","X":end.tick_end_ns.to_string(),"H":end.horizon_ns.to_string(),
        "T":end.ttl_end_ns.to_string(),"B":end.bound_ns.to_string(),
        "last_upper":span.last_upper,"not_before":end.not_before,"expires":end.expires,
        "point":format!("{:?}",e.point),"span":format!("{:?}",span.timing)
    }}))
}

impl Chosen {
    pub fn finish(self, c: &Contracts, i: &mut Intake, v: &Value) -> Result<Value> {
        fields(v, "d r1")?;
        let d = i.cut(&v["d"], 39)?;
        let r = &v["r1"];
        fields(
            r,
            "writer commit_id sha256 committed_ns read_ns parent revision step pending claims message_id payload",
        )?;
        let next = Frame::parse(r, Some(self.base.writer), self.p, d.ns)?;
        require(
            next.id != self.base.id
                && r["parent"] == self.base.id
                && number(&r["revision"])? == 2
                && number(&r["step"])? == 1
                && number(&r["claims"])? == 0,
            "head or claims",
        )?;
        let reply = match self.branch {
            Branch::Passive(passive) => {
                require(
                    r["message_id"].is_null() && r["pending"] == false,
                    "unexpected message",
                )?;
                let observed = gateway(passive.finish(&d.rows, &d.boundary, &d.reading))?;
                json!({"checked":null,"sample":sample(&observed)})
            }
            Branch::Meal(selected) => terminal(*selected, c, &d, &next, r)?,
        };
        require(self.outbox == r["payload"], "changed outbox")?;
        Ok(reply)
    }
}
