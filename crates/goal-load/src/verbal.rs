//! Exact fixture-derived jobs. No cycle or goal state enters a request.
use crate::{Result, SECOND, mul, require};
use emo_contracts::{Contracts, parse_bounded_json, sha256};
use language_worker::{Control, Job};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize)]
pub struct Request {
    pub id: String,
    pub lane: u64,
    pub offset_ns: u64,
    pub task: String,
    pub view: String,
    pub intent: String,
    pub control: String,
    pub prompt: String,
}

const TASK: &[u8] = include_bytes!("../../language-worker/fixtures/task.json");
const VIEW: &[u8] = include_bytes!("../../language-worker/fixtures/view.json");
const INTENT: &[u8] = include_bytes!("../../language-worker/fixtures/intent.json");
const CONTROL: &[u8] = include_bytes!("../../language-worker/fixtures/control.json");

pub fn requests(c: &Contracts, level: u64) -> Result<Vec<Request>> {
    let original = Job::validate(c, TASK, VIEW, INTENT)?;
    original.check(&serde_json::from_value(
        c.validate_language_control(CONTROL)?,
    )?)?;
    let mut queue = vec![];
    for round in 0..6 {
        for lane in 0..level {
            let subject = format!("load.{level}.{lane}");
            let id = format!("{subject}.{round}");
            let mut task = parse_bounded_json(TASK)?;
            let mut view = parse_bounded_json(VIEW)?;
            let mut intent = parse_bounded_json(INTENT)?;
            let mut control = parse_bounded_json(CONTROL)?;
            task["identity"] = json!({"agent_id":subject,"branch_id":format!("branch.{subject}"),"run_id":format!("run.{subject}")});
            task["source"] = json!({"source_id":format!("source.{subject}"),"source_boot_id":format!("boot.{subject}"),"source_seq":round+1});
            for key in ["agent_id", "branch_id"] {
                task["state"][key] = task["identity"][key].clone();
            }
            task["record_id"] = json!(format!("request.{id}"));
            task["task_id"] = json!(format!("task.{id}"));
            task["attempt_id"] = json!(format!("attempt.{id}"));
            task["read_set"][0]["resource_id"] = json!(format!("body.{subject}"));
            view["source_state"] = task["state"].clone();
            intent["source_state"] = task["state"].clone();
            view["source_workspace_id"] = json!(format!("workspace.{subject}"));
            view["source_self_model_id"] = json!(format!("self.{subject}"));
            view["verbal_report_view_id"] = json!(format!("view.{subject}"));
            intent["verbal_report_view_id"] = view["verbal_report_view_id"].clone();
            intent["communication_intent_id"] = json!(format!("intent.{subject}"));
            control["communication_intent_id"] = intent["communication_intent_id"].clone();
            let view = serde_json::to_string(&view)?;
            let intent = serde_json::to_string(&intent)?;
            for (i, (name, blob)) in [("view", &view), ("intent", &intent)]
                .into_iter()
                .enumerate()
            {
                task["inputs"][i]["artifact_id"] = json!(format!("{name}.blob.{id}"));
                task["inputs"][i]["byte_length"] = json!(blob.len());
                task["inputs"][i]["digest"] = json!(sha256(blob.as_bytes()));
                control[format!("{name}_sha256")] = task["inputs"][i]["digest"].clone();
            }
            for name in ["task_id", "attempt_id", "identity", "state", "read_set"] {
                control[name] = task[name].clone()
            }
            require(
                task["valid_until_sim_time_ms"] == 128000
                    && task["budget_ms"] == 8000
                    && task["clock"]["sim_time_ms"] == 120000
                    && task["rng_seed"] == 42
                    && control["sim_ms"] == 120000,
                "fixed language limits changed",
            )?;
            let task = serde_json::to_string(&task)?;
            control["task_sha256"] = json!(sha256(task.as_bytes()));
            let request = Request {
                id,
                lane,
                offset_ns: mul(round, 10 * SECOND)?,
                task,
                view,
                intent,
                control: serde_json::to_string(&control)?,
                prompt: original.prompt()?,
            };
            request.job(c)?;
            queue.push(request);
        }
    }
    Ok(queue)
}

impl Request {
    pub fn job(&self, c: &Contracts) -> Result<(Job, Control)> {
        let job = Job::validate(
            c,
            self.task.as_bytes(),
            self.view.as_bytes(),
            self.intent.as_bytes(),
        )?;
        let control =
            serde_json::from_value(c.validate_language_control(self.control.as_bytes())?)?;
        job.check(&control)?;
        require(
            job.seed() == 42 && job.budget_ms() == 8000 && job.prompt()? == self.prompt,
            "unauthorized language input",
        )?;
        Ok((job, control))
    }
    pub fn inputs(&self) -> [(&str, &str); 4] {
        [
            ("task", &self.task),
            ("view", &self.view),
            ("intent", &self.intent),
            ("control", &self.control),
        ]
    }
    pub fn directory(&self, root: &Path) -> PathBuf {
        root.join(&self.id)
    }
    pub fn args(&self, root: &Path, decoder: &Path, model: &Path) -> Vec<String> {
        let mut args = vec![];
        for (flag, _) in self.inputs() {
            args.push(format!("--{flag}"));
            args.push(self.directory(root).join(flag).display().to_string());
        }
        args.extend([
            "--llama-completion".into(),
            decoder.display().to_string(),
            "--model".into(),
            model.display().to_string(),
        ]);
        args
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Reply {
    Invalid,
    NoResponse,
    Valid {
        status: String,
        error: Option<String>,
        elapsed_ms: u64,
        outputs: usize,
    },
}
impl Reply {
    pub fn usable(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }
    pub fn timely_proposal(&self, outer_ns: u64) -> bool {
        matches!(self,Self::Valid{status,..} if status=="proposed") && outer_ns < 8 * SECOND
    }
    // Backend::generate has two model checks before spawn. It inspects
    // decoder output only after wait. Watch and general I/O can fail on
    // either side of spawn, so they supply no such constraint.
    pub fn requires_start(&self) -> Option<bool> {
        let Self::Valid { status, error, .. } = self else {
            return None;
        };
        if status == "proposed" {
            return Some(true);
        }
        match error.as_deref()? {
            "unregistered model size or file type"
            | "unregistered_model_digest"
            | "selected input exceeds this runner's prompt budget" => Some(false),
            "llama_cpp_failed"
            | "oversize_generated_output"
            | "empty_or_oversize_generated_output"
            | "invalid generated utterance" => Some(true),
            _ => None,
        }
    }
    pub fn check_elapsed(&self, minimum_ns: u64, until_exit: u64) -> Result<()> {
        if let Self::Valid { elapsed_ms, .. } = self {
            // Watch uses Duration::as_millis (floor), including a possible
            // fractional millisecond at each end of the comparison.
            require(
                (minimum_ns / 1_000_000..=until_exit / 1_000_000).contains(elapsed_ms),
                "worker elapsed outside decoder and process bounds",
            )?;
        }
        Ok(())
    }
}

fn check(c: &Contracts, request: &Request, raw: &[u8]) -> Result<Reply> {
    let (job, control) = request.job(c)?;
    let value = parse_bounded_json(raw)?;
    job.validate_fixed_result(c, &control, &value)?;
    let r = &value["worker_result"];
    let status = r["status"].as_str().ok_or("worker status")?.to_string();
    let outputs = r["outputs"].as_array().ok_or("worker outputs")?.len();
    require(
        outputs == usize::from(status == "proposed")
            && (outputs != 0
                || (value["candidate"].is_null() && value["candidate_utf8_json"].is_null())),
        "unexpected worker output",
    )?;
    Ok(Reply::Valid {
        status,
        outputs,
        error: r["error_code"].as_str().map(str::to_owned),
        elapsed_ms: r["elapsed_ms"].as_u64().ok_or("worker elapsed")?,
    })
}
pub fn reply(c: &Contracts, request: &Request, raw: &[u8]) -> Reply {
    if raw.is_empty() {
        Reply::NoResponse
    } else {
        check(c, request, raw).unwrap_or(Reply::Invalid)
    }
}
