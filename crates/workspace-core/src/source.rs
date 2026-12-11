use crate::{Result, hash};
use persistence::Scope;
use reference_run::Run;
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub sequence: u64,
    pub energy: i32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    pub agent: String,
    pub branch: String,
    pub message_id: String,
    pub request: String,
    pub revision: u64,
    pub sim_ms: u64,
    pub observation: Body,
    pub selected: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub intent: Intent,
    pub after: Body,
    pub intent_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Source {
    pub agent: String,
    pub branch: String,
    pub revision: u64,
    pub sim_ms: u64,
    pub phase: String,
    pub body: Body,
    pub open: Option<Intent>,
    pub previous_frame_sha256: Option<String>,
    pub frame_sha256: String,
    pub inputs: Vec<String>,
    pub receipt: Option<Receipt>,
    pub credits: u64,
}
pub fn load(run: &mut Run, scope: Scope, rev: u64) -> Result<Source> {
    let revision = i64::try_from(rev)?;
    let checked = run.recompute(scope, revision)?;
    let v = run.inspect(scope, Some(revision))?;
    if checked["matches"] != true || checked["recomputed_sha256"] != v["frame_sha256"] {
        return Err("reference source failed deterministic verification".into());
    }
    let snap = &v["snapshot"];
    if !matches!(
        snap["format"].as_str(),
        Some("emo.reference-run.v1" | "emo.reference-run.v2")
    ) || snap["mode"] != "REFERENCE_ONLY"
    {
        return Err("unsupported immutable source frame".into());
    }
    // inspect also offers current dispatch status; it is outside this historical projection.
    let phase = txt(snap, "phase")?;
    let receipt = if phase == "settled" {
        Some(serde_json::from_value(v["inputs"][0]["value"].clone())?)
    } else {
        None
    };
    Ok(Source {
        agent: txt(snap, "agent")?,
        branch: txt(snap, "branch")?,
        revision: rev,
        sim_ms: snap["sim_ms"].as_u64().ok_or("missing logical time")?,
        phase,
        body: serde_json::from_value(snap["observation"].clone())?,
        open: serde_json::from_value(snap["open"].clone())?,
        previous_frame_sha256: serde_json::from_value(snap["previous_frame_sha256"].clone())?,
        frame_sha256: txt(&v, "frame_sha256")?,
        inputs: serde_json::from_value(snap["input_ids"].clone())?,
        receipt,
        credits: snap["state_summary"]["value_state"]["total_unique_credited_outcomes"]
            .as_u64()
            .ok_or("missing source ledger total")?,
    })
}
fn txt(v: &Value, k: &str) -> Result<String> {
    Ok(v[k].as_str().ok_or("missing source string")?.into())
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HorizonSample {
    pub first_revision: u64,
    pub agent: String,
    pub branch: String,
    pub action: String,
    pub start_energy: i32,
    pub delta: i32,
    pub elapsed_ms: u64,
    pub selection: String,
    pub receipt: String,
    pub observation: String,
}
pub fn sample(frames: &[Source]) -> Result<HorizonSample> {
    let [start, receipt, observed] = frames else {
        return Err("expected selection, receipt, next observed scene".into());
    };
    let i = start
        .open
        .as_ref()
        .ok_or("sample missing earlier selection")?;
    let r = receipt
        .receipt
        .as_ref()
        .ok_or("sample missing confirmed receipt")?;
    if i != &r.intent
        || observed.phase != "selected"
        || r.after != observed.body
        || start.body != i.observation
        || receipt.previous_frame_sha256.as_ref() != Some(&start.frame_sha256)
        || observed.previous_frame_sha256.as_ref() != Some(&receipt.frame_sha256)
        || observed.agent != start.agent
        || observed.branch != start.branch
        || receipt.sim_ms != start.sim_ms
    {
        return Err("inconsistent calibration triplet".into());
    }
    Ok(HorizonSample {
        first_revision: start.revision,
        agent: start.agent.clone(),
        branch: start.branch.clone(),
        action: i.selected.clone(),
        start_energy: i.observation.energy,
        delta: observed.body.energy - i.observation.energy,
        elapsed_ms: observed
            .sim_ms
            .checked_sub(start.sim_ms)
            .ok_or("clock regressed")?,
        selection: start.frame_sha256.clone(),
        receipt: receipt.frame_sha256.clone(),
        observation: observed.frame_sha256.clone(),
    })
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calibration {
    pub fit: HorizonSample,
    pub heldout: HorizonSample,
}
impl Calibration {
    pub fn validate(&self) -> Result<()> {
        let a = &self.fit;
        let b = &self.heldout;
        if (a.agent.as_str(), a.branch.as_str()) == (b.agent.as_str(), b.branch.as_str())
            || a.action != b.action
            || a.start_energy != b.start_energy
            || a.elapsed_ms != b.elapsed_ms
            || ![1000, 5000, 30000].contains(&a.elapsed_ms)
            || a.observation == b.observation
        {
            return Err("separate comparable fixture calibration histories required".into());
        }
        Ok(())
    }
    pub fn reference(&self) -> Result<String> {
        hash(self)
    }
}
