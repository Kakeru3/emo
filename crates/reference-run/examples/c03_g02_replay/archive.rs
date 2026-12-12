//! Researcher-side allowlist. Only the original bytes inside "value" enter the journal.
use super::*;
use std::{collections::BTreeSet, io::Write, process::Stdio};

const OUTER: &str = "97a3d58383bf392dff6402404872378c28e012d5236565d000e77e6aeb7f7d23";
const INNER: &str = "32d465faece34adb92e5da0039cd4cfbd7ad00d799f3244f49d7c243e1e3a1d1";
const SEAL: &str = "89446523296049b5f49eda7b193f16cd4bca886e9ad17e36341b7332d8b11da2";
const ORIGINAL: &str = "g02-1797019024308666223";
const OWNER: &str = "G02Resident";
const PROFILE: &str = "private.g02.v2";
const FOOD: &str = "minecraft:apple";
const PLAN: [(usize, &str, &str, usize, &str); 7] = [
    (2, "acquire.before", "acquire.jsonl", 2, "ready"),
    (3, "acquire.pickup", "acquire.jsonl", 3, "received"),
    (4, "eat.before", "eat.jsonl", 2, "ready"),
    (5, "eat", "eat.jsonl", 3, "proposal"),
    (7, "transfer.before", "transfer.jsonl", 2, "ready"),
    (9, "transfer", "transfer.jsonl", 3, "proposal"),
    (11, "reconnect.absolute", "resident_final.jsonl", 2, "ready"),
];

// No filesystem extraction. Feed tar the same bytes that were hashed, without TAR_OPTIONS.
fn member(bytes: &[u8], name: &str) -> Result<Vec<u8>> {
    let mut tar = Command::new("tar")
        .env_clear()
        .env("PATH", env::var_os("PATH").ok_or("PATH")?)
        .args(["-xzOf", "-", name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = tar.stdin.take().ok_or("tar stdin")?;
    let out = std::thread::scope(|s| -> Result<_> {
        let feed = s.spawn(move || input.write_all(bytes));
        let out = tar.wait_with_output()?;
        feed.join().map_err(|_| "tar feed")??;
        Ok(out)
    })?;
    check(out.status.success() && !out.stdout.is_empty(), name)?;
    Ok(out.stdout)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub slot_id: String,
    item_ref: Option<String>,
    pub quantity: u64,
    component_digest: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    inventory_id: String,
    owner_ref: String,
    visibility: String,
    pub revision: u64,
    observed_complete: bool,
    slot_layout_id: String,
    pub slots: Vec<Slot>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pickup {
    client_packet_seq: u64,
    kind: String,
    amount: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Food {
    packet: u64,
    points: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    owner: String,
    pub source_session: String,
    watermark: u64,
    absolute_packet: u64,
    login_packet: u64,
    entity_id: u64,
    body_generation: u64,
    normal_body: bool,
    health: f64,
    pub slot_packets: Vec<u64>,
    food: Food,
    pub inventory: Inventory,
    own_events: Vec<Pickup>,
    vanilla_stacks: bool,
}
impl Observation {
    pub fn is_absolute(&self) -> bool {
        self.absolute_packet == self.inventory.revision
    }
    pub fn apples(&self) -> u64 {
        self.inventory.slots[36].quantity
    }
    pub fn pickup(&self) -> Option<u64> {
        self.own_events.first().map(|e| e.client_packet_seq)
    }
    fn validate(&self, qty: u64, start: Option<&Observation>) -> Result<()> {
        let inv = &self.inventory;
        check(
            self.owner == OWNER
                && !self.source_session.is_empty()
                && self.body_generation == 1
                && self.normal_body
                && self.health > 0.
                && self.vanilla_stacks
                && self.login_packet > 0
                && self.login_packet < self.absolute_packet
                && self.absolute_packet <= inv.revision
                && inv.revision <= self.watermark
                && self.food.packet >= self.login_packet
                && self.food.packet <= self.watermark
                && self.food.points <= 20
                && inv.owner_ref == OWNER
                && inv.inventory_id == "own.G02Resident"
                && inv.visibility == "own_body"
                && inv.observed_complete
                && inv.slot_layout_id == "java.777.player_menu"
                && inv.slots.len() == 46
                && self.slot_packets.len() == 46,
            "incomplete or foreign player menu",
        )?;
        for (i, (slot, packet)) in inv.slots.iter().zip(&self.slot_packets).enumerate() {
            let n = if i == 36 { qty } else { 0 };
            check(
                slot.slot_id == format!("slot.{i}")
                    && slot.quantity == n
                    && slot.component_digest.is_none()
                    && slot.item_ref.as_deref() == (n > 0).then_some(FOOD)
                    && *packet
                        == if i == 36 {
                            inv.revision
                        } else {
                            self.absolute_packet
                        },
                "slot identity, item, quantity or packet",
            )?;
        }
        if let Some(before) = start {
            let [e] = self.own_events.as_slice() else {
                return Err("one pickup required".into());
            };
            check(
                before.source_session == self.source_session
                    && self.entity_id == before.entity_id
                    && self.absolute_packet == before.absolute_packet
                    && before.watermark < e.client_packet_seq
                    && e.client_packet_seq < inv.revision
                    && e.kind == "own_item_pickup"
                    && e.amount == 3,
                "own pickup chronology",
            )
        } else {
            check(
                self.own_events.is_empty() && self.absolute_packet == inv.revision,
                "fresh absolute required",
            )
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    profile: String,
    actor: String,
    branch: String,
    pub verb: String,
    step_id: String,
    pub session: String,
    pub revision: u64,
    pub quantity: u64,
    pub slot: u64,
    expires_ms: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Body {
    Observation(Box<Observation>),
    Proposal(Proposal),
}
impl Body {
    pub fn session(&self) -> &str {
        match self {
            Self::Observation(o) => &o.source_session,
            Self::Proposal(p) => &p.session,
        }
    }
    pub fn observed(&self) -> Result<&Observation> {
        match self {
            Self::Observation(o) => Ok(o),
            _ => Err("observation required".into()),
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Clock {
    mono_ns: u64,
    unix_us: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    stage: String,
    clock: Clock,
    value: Body,
}

pub fn split(line: &str, stage: &str) -> Result<(&'static str, Body, Vec<u8>)> {
    let row: Row = serde_json::from_str(line)?;
    check(
        row.stage == stage && serde_json::to_string(&row)? == line,
        "stage or wrapper shape",
    )?;
    let raw = line
        .strip_suffix('}')
        .and_then(|s| s.split_once(",\"value\":"))
        .ok_or("missing value")?
        .1
        .as_bytes();
    check(serde_json::to_vec(&row.value)? == raw, "unbound raw value")?;
    let kind = match row.value {
        Body::Observation(_) => "observation",
        Body::Proposal(_) => "proposal",
    };
    check(
        matches!(
            (stage, kind),
            ("ready" | "received", "observation") | ("proposal", "proposal")
        ),
        "prohibited stage",
    )?;
    Ok((kind, row.value, raw.to_vec()))
}

#[derive(Debug, Clone)]
pub struct Event {
    pub rev: i64,
    pub id: String,
    pub raw: Vec<u8>,
    pub body: Body,
    pub line: i64,
}
impl Event {
    pub fn source(&self) -> persistence::Source<'_> {
        persistence::Source {
            world_id: "c03.replay",
            world_epoch: 1,
            world_boot_id: "historical.v1",
            source_id: "own.log",
            source_boot_id: self.body.session(),
            source_seq: self.line,
        }
    }
    pub fn commit_id(&self) -> String {
        format!("apply.{}", self.id)
    }
    pub fn message_id(&self) -> Option<String> {
        matches!(self.body, Body::Proposal(_)).then(|| format!("archive.{}", self.id))
    }
}

pub fn validate(events: &[Event]) -> Result<()> {
    check(events.len() == PLAN.len(), "seven inputs required")?;
    let mut sessions = BTreeSet::new();
    for (i, e) in events.iter().enumerate() {
        let (_, id, _, line, stage) = PLAN[i];
        check(
            e.rev == i as i64 + 1 && e.id == format!("c03.{id}") && e.line == line as i64,
            "adoption order",
        )?;
        match &e.body {
            Body::Observation(o) => {
                check(stage != "proposal", "proposal replaced")?;
                let before = if stage == "received" {
                    Some(events[i - 1].body.observed()?)
                } else {
                    check(sessions.insert(&o.source_session), "session reused")?;
                    None
                };
                o.validate([0, 3, 3, 0, 2, 0, 1][i], before)?;
            }
            Body::Proposal(p) => {
                check(stage == "proposal", "observation replaced")?;
                let prior = events[i - 1].body.observed()?;
                check(
                    p.profile == PROFILE
                        && p.actor == OWNER
                        && p.branch == ORIGINAL
                        && p.step_id == id
                        && p.verb == if id == "eat" { "eat" } else { "drop" }
                        && p.slot == 0
                        && p.session == prior.source_session
                        && p.quantity == prior.apples()
                        && p.revision == prior.inventory.revision,
                    "proposal precondition",
                )?;
            }
        }
    }
    Ok(())
}

// The old registration, gaps and reconciliations are checks on custody only.
// Reconstruct their exact compact field order from the allowed bytes.
fn auxiliary(frames: &[&Value], registration: &str, events: &[Event]) -> Result<()> {
    let bound = |rev: usize, id: &str, bytes: String| {
        check(
            frames[rev - 1]["id"] == id && frames[rev - 1]["sha256"] == sha(bytes.as_bytes()),
            id,
        )
    };
    bound(
        1,
        "study.open",
        format!(
            r#"{{"profile":"private.g02.registration.v1","registration_sha256":"{registration}"}}"#
        ),
    )?;
    for (i, rev, id) in [(2, 6, "eat"), (4, 10, "transfer")] {
        let old = events[i].body.observed()?;
        let fresh = events[i + 2].body.observed()?;
        let session = serde_json::to_string(&old.source_session)?;
        let revision = old.inventory.revision;
        bound(
            rev,
            &format!("{id}.observation-gap"),
            format!(
                r#"{{"profile":"private.g02.read_gap.v1","owner":"{OWNER}","source_session":{session},"last_known_revision":{revision},"require_fresh_absolute":true}}"#
            ),
        )?;
        bound(
            rev + 2,
            &format!("{id}.resynchronized"),
            format!(
                r#"{{"profile":"private.g02.inventory-restored.v1","owner":"{OWNER}","previous_session":{session},"previous_revision":{revision},"previous_known_apples":{},"source_session":{},"inventory":{},"known_apples":{},"inferred_actions":[]}}"#,
                old.apples(),
                serde_json::to_string(&fresh.source_session)?,
                serde_json::to_string(&fresh.inventory)?,
                fresh.apples()
            ),
        )?;
    }
    Ok(())
}

pub fn read() -> Result<(Vec<Event>, Value)> {
    let outer = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/ai-dev/implementation/acceptance-runs/G02-native-captures.tar.gz"),
    )?;
    check(sha(&outer) == OUTER, "outer capture digest")?;
    let inner = member(&outer, "historical/native-capture.tar.gz")?;
    check(sha(&inner) == INNER, "historical capture digest")?;
    let bytes = member(&inner, "./seal.json")?;
    check(sha(&bytes) == SEAL, "seal digest")?;
    let seal: Value = serde_json::from_slice(&bytes)?;
    check(
        seal["profile"] == "private.g02.archive-seal.v2" && seal["branch"] == ORIGINAL,
        "seal identity",
    )?;
    let sealed = |name: &str| -> Result<String> {
        let raw = member(&inner, &format!("./{name}"))?;
        check(seal["files"][name] == sha(&raw), name)?;
        Ok(String::from_utf8(raw)?)
    };
    let registration = sealed("registration.json")?;
    let reg: Value = serde_json::from_str(&registration)?;
    check(
        reg["profile"] == PROFILE
            && reg["branch"] == ORIGINAL
            && reg["protocol"] == 777
            && reg["actors"] == json!([OWNER, "G02Partner"])
            && reg["food"] == FOOD
            && reg["initial_donor_supply"] == 3
            && reg["registration_sha256"] == seal["files"]["protocol.md"]
            && reg["capture_sha256"] == seal["files"]["capture-protocol.md"],
        "registration",
    )?;
    let frames: Vec<_> = seal["database"]["frames"]
        .as_array()
        .ok_or("frames")?
        .iter()
        .filter(|f| f["actor"] == OWNER)
        .collect();
    check(
        frames.len() == 12
            && frames
                .iter()
                .enumerate()
                .all(|(i, f)| f["revision"] == i + 1 && f["epoch"] == 1),
        "historical frame sequence",
    )?;
    let mut events = Vec::new();
    let mut projection = Vec::new();
    for (original, id, name, n, stage) in PLAN {
        let text = sealed(name)?;
        let connected: Value =
            serde_json::from_str(text.lines().next().ok_or("missing connection")?)?;
        let line = text.lines().nth(n - 1).ok_or("missing row")?;
        let (kind, body, raw) = split(line, stage)?;
        check(
            connected["stage"] == "connected"
                && connected["value"]["actor"] == OWNER
                && connected["value"]["session"] == body.session()
                && connected["value"]["clock_domain"] == reg["clock_domain"]
                && connected["value"]["survival"] == true,
            "source connection",
        )?;
        let frame = frames[original - 1];
        check(
            frame["id"] == id && frame["sha256"] == sha(&raw),
            "raw value not a sealed resident frame",
        )?;
        let action = &seal["database"]["actions"][id];
        if stage == "proposal" {
            check(
                action["actor"] == OWNER
                    && action["branch"] == ORIGINAL
                    && action["writer_epoch"] == 1
                    && action["revision"] == original
                    && action["payload_sha256"] == sha(&raw)
                    && action["receipt"] == "UNKNOWN"
                    && action["closed_by"] == "gateway_boundary",
                "original action ledger",
            )?;
        } else {
            check(action.is_null(), "unexpected original action")?;
        }
        let e = Event {
            rev: events.len() as i64 + 1,
            id: format!("c03.{id}"),
            raw,
            body,
            line: n as i64,
        };
        projection.push(json!({"member":name,"file_sha256":seal["files"][name],"line":n,"line_sha256":sha(line.as_bytes()),"stage":stage,
            "original_frame":frame,"original_action_payload_sha256":action["payload_sha256"],"original_receipt":action["receipt"],"closed_by":action["closed_by"],
            "kind":kind,"session":e.body.session(),"event_id":e.id,"replay_revision":e.rev,"expected_previous":e.rev-1,"sim_ms":100*e.rev}));
        events.push(e);
    }
    validate(&events)?;
    let reg_hash = sha(registration.as_bytes());
    auxiliary(&frames, &reg_hash, &events)?;
    Ok((
        events,
        json!({"outer_sha256":OUTER,"historical_sha256":INNER,"seal_sha256":SEAL,"registration_sha256":reg_hash,
        "original_commit":"1627b201c4f9dba3dddfe5d6f93501195196425c","original_branch":ORIGINAL,
        "projection":projection,"verified_resident_frames":frames}),
    ))
}
