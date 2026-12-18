//! Independent JSON and protobuf originals. No Gateway value builders.
use super::*;

fn local_binding() -> Value {
    json!({"agent":"solo","branch":"branch-A","run":"run-6","world":["valley",4,"winter"],
        "epochs":[11,22,33],"gateway":"gw-7","receiver":"receiver-9","connection":"java-19",
        "login":"login-20","reservation":"hold-5","body":"body-A","clock":"monotonic-A"})
}

fn local_operation() -> Value {
    json!({"message":"msg-73","record":"intent-3","action":"apple","step":"eat","parent":"lunch","goal":"meal"})
}

pub fn own() -> b::Input {
    let original = json!({"type":"own","record":"hud-81","binding":local_binding(),
        "ingress":6,"sync":{"source":["valley",4,"winter","own","own-b",51],"clock":"monotonic-A",
          "login":"login-20","connection":"java-19","ingress":5,"received_ns":I.to_string(),
          "tick":399,"world_ms":19950},
        "received_at":UTC,"applied_revision":40,"facts":{
           "body":[79,true,true,true,13],"inventory":["bag","solo",61,40,true,"minecraft:apple",true,3,true],
           "goal":["meal",34,true]}}).to_string().into_bytes();
    b::Input {
        reading: reading(6),
        id: "hud-81".into(),
        original,
        received_at: UTC.into(),
        revision: 40,
    }
}

pub fn payload() -> Value {
    json!({
        "schema_version":2,"kind":"action_intent","record_id":"intent-3",
        "identity":{"agent_id":"solo","branch_id":"branch-A","run_id":"run-6"},
        "source":{"source_id":"writer","source_boot_id":"writer-b","source_seq":3},
        "action_id":"apple","step_id":"eat","parent_intent_id":"lunch","goal_ref":"meal",
        "state":{"agent_id":"solo","branch_id":"branch-A","state_revision":40,"writer_epoch":11,
            "model_bundle_id":"bundle-42","config_digest":sha256(b"config")},
        "clock":{"world_id":"valley","world_epoch":4,"world_boot_id":"winter","game_tick":399,
            "world_sim_time_ms":19950,"core_step":17,"sim_time_ms":1700,"received_at":UTC},
        "embodiment_epoch":22,"goal_epoch":33,"lease_duration_ms":300,
        "not_before_game_tick":399,"expires_game_tick":481,"command_ttl_ms":4000,
        "command":{"type":"consume","item_ref":"minecraft:apple","quantity":1},
        "preconditions":[{"resource_type":"body","resource_id":"body-A","revision":79},
            {"resource_type":"inventory","resource_id":"bag","revision":61},
            {"resource_type":"goal","resource_id":"meal","revision":34}],
        "retry_policy":"reconcile_before_retry"
    })
}

pub fn envelope(payload: Vec<u8>) -> Vec<u8> {
    Envelope {
        schema_id: INTENT.into(),
        schema_digest: contracts().schema_digest(INTENT).unwrap().into(),
        payload_sha256: sha256(&payload),
        payload_utf8_json: payload,
    }
    .encode_to_vec()
}

pub fn pair(p: u64, intent: Vec<u8>) -> Plan {
    let marker = |kind: &str| {
        json!({"type":kind,"binding":local_binding(),"operation":local_operation(),
        "selected_ns":p.to_string(),"intent":sha256(&intent),"hand":"main","slot":40})
        .to_string()
        .into_bytes()
    };
    Plan {
        press: marker("press"),
        release: marker("conditional_release"),
        intent,
    }
}

pub fn seal(mut row: Row) -> Stored {
    row.state =
        json!({"binding":local_binding(),"operation":local_operation(),"revision":row.revision,
        "step":row.step,"sim_ms":row.sim_ms,"model":"bundle-42","config":sha256(b"config"),
        "input":row.input_sha256,"applied_revision":40,"status":format!("{:?}",row.status)})
        .to_string()
        .into_bytes();
    let original = json!({"id":row.id,"revision":row.revision,"kind":format!("{:?}",row.kind),
        "parent":row.parent.as_ref().map(|h|(&h.id,h.revision,&h.digest)),
        "selected_ns":row.selected_ns.to_string(),"committed_ns":row.committed_ns.map(|v|v.to_string()),
        "state":sha256(&row.state),"outbox":row.outbox.as_ref().map(|plan|json!({
            "message":"msg-73","intent":sha256(&plan.intent),"press":sha256(&plan.press),"release":sha256(&plan.release)
        }))}).to_string().into_bytes();
    Stored {
        head: Head {
            id: row.id.clone(),
            revision: row.revision,
            digest: sha256(&original),
        },
        row,
        original,
    }
}

pub fn next(parent: &Stored, at: u64, kind: Kind, status: Status) -> Stored {
    let mut row = parent.row.clone();
    row.revision += 1;
    row.id = format!("r-{}", row.revision);
    row.parent = Some(parent.head.clone());
    row.committed_ns = Some(at);
    row.kind = kind;
    row.step += u64::from(kind != Kind::Control);
    row.sim_ms = row.step * 100;
    row.status = status;
    row.outbox = None;
    seal(row)
}

/// The host owns a byte-for-byte copy of every confirmed original. Each
/// inspection gets its own read, independent of the subject's head.
pub struct Case {
    pub reg: b::Registration,
    pub boot: t::Plan,
    pub input: b::Input,
    pub j: t::Boundary,
    pub before: Vec<b::Observation>,
    pub at: t::Boundary,
    pub p_reading: Reading,
    pub choice: t::Choice,
    pub selection: Selection,
    pub base: Stored,
    pub limit: Option<u64>,
}

impl Case {
    pub fn new(p: u64, x: u64) -> Self {
        let input = own();
        let base = seal(Row {
            binding: binding(),
            operation: operation(),
            model: "bundle-42".into(),
            config_digest: sha256(b"config"),
            selected_ns: p,
            input_sha256: sha256(&input.original),
            applied_revision: 40,
            id: "r-40".into(),
            parent: None,
            revision: 40,
            step: 17,
            sim_ms: 1700,
            committed_ns: Some(C),
            kind: Kind::Anchor,
            status: Status::Selected,
            state: vec![],
            outbox: None,
        });
        let mut value = payload();
        value["expires_game_tick"] = json!(x);
        let plan = pair(p, envelope(value.to_string().into_bytes()));
        let at = boundary(p, &reading(7));
        let choice = t::Choice {
            scope: scope(),
            at: t::Reading::Ns(p),
            cut: at.cut,
            record_id: "intent-3".into(),
            action_id: "apple".into(),
            step_id: "eat".into(),
            parent_intent_id: "lunch".into(),
            goal_ref: Some("meal".into()),
            source_seq: 3,
            revision: 40,
            model: "bundle-42".into(),
            config_digest: sha256(b"config"),
            world_sim_time_ms: 19950,
            core_step: 17,
            sim_time_ms: 1700,
            received_at: UTC.into(),
            wire_sha256: sha256(&plan.intent),
        };
        let selection = Selection {
            binding: binding(),
            operation: operation(),
            base: base.head.clone(),
            model: "bundle-42".into(),
            config_digest: sha256(b"config"),
            chosen_ns: p,
            intent_source: cursor(false, 3),
            received_at: UTC.into(),
            own: reading(6),
            input_id: "hud-81".into(),
            input: input.original.clone(),
            not_before: 399,
            expires: x,
            ttl_ms: 4000,
            plan,
        };
        let seventh = other(&reading(6), (L + 19_998 * MS).min(p), Signal::OtherSample);
        Self {
            reg: registration(),
            boot: super::plan(),
            input,
            j: boundary(J, &reading(6)),
            before: vec![seventh],
            at,
            p_reading: reading(7),
            choice,
            selection,
            base,
            limit: None,
        }
    }

    pub fn normal() -> Self {
        Self::new(P, 481)
    }

    pub fn anchor(&mut self, at: u64) {
        self.base.row.committed_ns = Some(at);
        self.base = seal(self.base.row.clone());
        self.selection.base = self.base.head.clone();
    }

    pub fn replace_intent(&mut self, bytes: Vec<u8>) {
        self.choice.wire_sha256 = sha256(&bytes);
        self.selection.plan = pair(self.selection.chosen_ns, bytes);
    }

    pub fn choose(self) -> Result<Chosen, b::Fault> {
        let host = Host {
            writer: self.reg.coordinator.clone(),
            gate: self.reg.gateway.clone(),
            binding: binding(),
        };
        let mut receiver = self.reg.prepare(self.boot)?.activate(&launch())?;
        for arrival in initial() {
            receiver.receive(&arrival)?;
        }
        let captured = receiver.capture(&self.j, self.input)?;
        let selection = b::AtSelection {
            rows: &self.before,
            boundary: &self.at,
            reading: &self.p_reading,
            limit_ns: self.limit,
        };
        let plan = self.selection.plan.clone();
        let p = self.selection.chosen_ns;
        let selected = captured.select(
            contracts(),
            selection,
            &self.choice,
            self.selection,
            self.base.clone(),
        )?;
        let mut row = next(&self.base, p + 5 * MS, Kind::Outbox, Status::Committed).row;
        row.outbox = Some(plan);
        let saved = seal(row);
        let eighth = other(&self.p_reading, p + 3 * MS, Signal::OtherSample);
        let current = host.current(p + 7 * MS, Status::Selected, &eighth.reading);
        Ok(Chosen {
            selected,
            host,
            base: self.base,
            saved,
            at: boundary(p + 7 * MS, &eighth.reading),
            current,
            rows: vec![eighth],
        })
    }
}

pub struct Chosen {
    pub selected: b::Selected,
    pub host: Host,
    pub base: Stored,
    pub saved: Stored,
    pub at: t::Boundary,
    pub current: Current,
    pub rows: Vec<b::Observation>,
}

impl Chosen {
    pub fn commit(self) -> Result<(Driver, b::Report), b::Fault> {
        let read = self.saved.clone();
        let reading = self.current.reading.clone();
        let (owner, report) =
            self.selected
                .commit(contracts(), &self.rows, &self.at, self.current, &read)?;
        Ok((
            Driver {
                host: self.host,
                owner,
                history: vec![self.base, self.saved],
                reading,
                status: Status::Committed,
            },
            report,
        ))
    }
}
