//! Trusted fixture inputs. Only immutable, synchronized bytes are presented to
//! the decision engine. These writes are not a transaction or a recovery API.
use super::*;
use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
};
use worker_rpc::wire::{AgentScope, EpochFence, StreamCursor, WorldBinding};

pub fn bytes(v: Value) -> Vec<u8> {
    serde_json::to_vec(&v).expect("JSON value")
}

pub struct Files {
    dir: tempfile::TempDir,
    pub originals: std::collections::BTreeMap<String, String>,
}

impl Files {
    pub fn new() -> Result<Self> {
        Ok(Self {
            dir: tempfile::Builder::new()
                .prefix("synthetic-gateway-")
                .permissions(Permissions::from_mode(0o700))
                .tempdir()?,
            originals: Default::default(),
        })
    }

    pub fn put(&mut self, raw: &[u8]) -> Result<Vec<u8>> {
        let digest = sha256(raw);
        let path = self.dir.path().join(&digest);
        if !self.originals.contains_key(&digest) {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            f.write_all(raw)?;
            f.sync_all()?;
            File::open(self.dir.path())?.sync_all()?;
        }
        let read = self.get(&digest)?;
        if read != raw {
            return Err("original bytes changed".into());
        }
        self.originals.insert(digest, hex::encode(&read));
        Ok(read)
    }

    fn get(&self, digest: &str) -> Result<Vec<u8>> {
        let raw = fs::read(self.dir.path().join(digest))?;
        if sha256(&raw) != digest {
            return Err("journal mismatch".into());
        }
        Ok(raw)
    }

    pub fn save(&mut self, mut row: Row) -> Result<Stored> {
        row.state = bytes(row.state_value());
        let original = bytes(row.record_value());
        let head = Head {
            id: row.id.clone(),
            revision: row.revision,
            digest: sha256(&original),
        };
        self.put(&row.state)?;
        self.put(&original)?;
        self.read(&Stored {
            row,
            head,
            original,
        })
    }

    pub fn read(&self, index: &Stored) -> Result<Stored> {
        let mut record = index.clone();
        record.original = self.get(&index.head.digest)?;
        record.row.state = self.get(&sha256(&index.row.state))?;
        if let Some(p) = &mut record.row.outbox {
            p.intent = self.get(&sha256(&p.intent))?;
            p.press = self.get(&sha256(&p.press))?;
            p.release = self.get(&sha256(&p.release))?;
        }
        Ok(record)
    }
}

fn cursor(source: &str, seq: u64) -> StreamCursor {
    StreamCursor {
        world_id: "private".into(),
        world_epoch: Some(2),
        world_boot_id: "world-5".into(),
        source_id: source.into(),
        source_boot_id: format!("{source}-1"),
        source_seq: Some(seq),
    }
}

pub fn anchor(contracts: &Contracts, files: &mut Files) -> Result<(Selection, Stored)> {
    let binding = Binding {
        scope: AgentScope {
            agent_id: "demo".into(),
            branch_id: "reference".into(),
        },
        run: "run-3".into(),
        fence: EpochFence {
            writer_epoch: Some(8),
            embodiment_epoch: Some(4),
            goal_epoch: Some(2),
        },
        world: WorldBinding {
            world_id: "private".into(),
            world_epoch: Some(2),
            world_boot_id: "world-5".into(),
        },
        gateway_boot: "gateway-7".into(),
        receiver: "receiver-9".into(),
        connection: "channel-9".into(),
        login: "login-4".into(),
        reservation: "hold-1".into(),
        body: "avatar-4".into(),
        domain: "local".into(),
    };
    let operation = Operation {
        message_id: "outbox-1".into(),
        record_id: "intent-1".into(),
        action_id: "consume-1".into(),
        step_id: "use-1".into(),
        parent_intent_id: "meal-1".into(),
        goal_ref: "meal".into(),
    };
    let own = Reading {
        binding: binding.clone(),
        ingress: 90,
        signal: Signal::OtherSample,
        sync: Some(Sync {
            cursor: cursor("player", 90),
            domain: "local".into(),
            login: "login-4".into(),
            connection: "channel-9".into(),
            ingress: 90,
            received_ns: 0,
            tick: 800,
            world_ms: 40000,
        }),
        facts: Some(Facts {
            body_revision: 26,
            alive: true,
            ordinary_survival: true,
            can_act: true,
            food: 12,
            inventory: "inventory".into(),
            owner: "demo".into(),
            inventory_revision: 5,
            selected_slot: 40,
            main_hand: true,
            item: "minecraft:apple".into(),
            ordinary_stack: true,
            count: 3,
            off_hand_empty: true,
            goal: "meal".into(),
            goal_revision: 6,
            active: true,
        }),
    };
    let config_digest = sha256(b"synthetic");
    let received_at = "2026-12-08T00:00:00Z";
    let payload = bytes(json!({
        "schema_version":2,"kind":"action_intent","record_id":"intent-1",
        "identity":{"agent_id":"demo","branch_id":"reference","run_id":"run-3"},
        "source":{"source_id":"coordinator","source_boot_id":"coordinator-1","source_seq":16},
        "action_id":"consume-1","step_id":"use-1","parent_intent_id":"meal-1","goal_ref":"meal",
        "state":{"agent_id":"demo","branch_id":"reference","state_revision":40,
            "writer_epoch":8,"model_bundle_id":"reference","config_digest":config_digest},
        "clock":{"world_id":"private","world_epoch":2,"world_boot_id":"world-5","game_tick":800,
            "world_sim_time_ms":40000,"core_step":12,"sim_time_ms":1200,"received_at":received_at},
        "embodiment_epoch":4,"goal_epoch":2,"lease_duration_ms":300,"not_before_game_tick":800,
        "expires_game_tick":1000,"command_ttl_ms":4000,
        "command":{"type":"consume","item_ref":"minecraft:apple","quantity":1},
        "preconditions":[{"resource_type":"body","resource_id":"avatar-4","revision":26},
            {"resource_type":"inventory","resource_id":"inventory","revision":5},
            {"resource_type":"goal","resource_id":"meal","revision":6}],
        "retry_policy":"reconcile_before_retry"
    }));
    let intent = worker_rpc::envelope(contracts, INTENT, files.put(&payload)?)?.encode_to_vec();
    let mut s = Selection {
        binding: binding.clone(),
        operation: operation.clone(),
        base: Head {
            id: "commit-40".into(),
            revision: 40,
            digest: String::new(),
        },
        model: "reference".into(),
        config_digest,
        chosen_ns: 0,
        intent_source: cursor("coordinator", 16),
        received_at: received_at.into(),
        own,
        input_id: "player-90".into(),
        input: vec![],
        not_before: 800,
        expires: 1000,
        ttl_ms: 4000,
        plan: Plan {
            intent,
            press: vec![],
            release: vec![],
        },
    };
    s.input = files.put(&bytes(s.input_value()))?;
    s.plan.press = bytes(s.marker_value(false));
    s.plan.release = bytes(s.marker_value(true));
    let base = files.save(Row {
        binding,
        operation,
        selected_ns: 0,
        model: s.model.clone(),
        config_digest: s.config_digest.clone(),
        input_sha256: sha256(&s.input),
        applied_revision: 40,
        id: "commit-40".into(),
        parent: None,
        revision: 40,
        step: 12,
        sim_ms: 1200,
        committed_ns: Some(0),
        kind: Kind::Anchor,
        status: Status::Selected,
        state: vec![],
        outbox: None,
    })?;
    s.base = base.head.clone();
    Ok((s, base))
}

pub fn successor(
    files: &mut Files,
    previous: &Stored,
    plan: Option<&Plan>,
    at: u64,
) -> Result<Stored> {
    let mut r = previous.row.clone();
    r.parent = Some(previous.head.clone());
    r.revision += 1;
    r.id = format!("commit-{}", r.revision);
    r.step += 1;
    r.sim_ms += 100;
    r.committed_ns = Some(at);
    if let Some(p) = plan {
        r.kind = Kind::Outbox;
        r.status = Status::Committed;
        r.outbox = Some(Plan {
            intent: files.put(&p.intent)?,
            press: files.put(&p.press)?,
            release: files.put(&p.release)?,
        });
    } else {
        r.kind = Kind::Core;
        r.status = Status::Running;
        r.outbox = None;
    }
    files.save(r)
}
