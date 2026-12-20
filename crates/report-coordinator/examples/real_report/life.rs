//! Publication proof before either life can be issued.
use super::*;
use language_worker::{Control, INTENT, Job, MODEL_ID, OUTPUT, VIEW};
use rustls_pki_types::{CertificateDer, pem::PemObject};

pub struct Life {
    pub n: u64,
    pub agent: String,
    pub branch: String,
    pub publisher: String,
    pub worker: String,
    pub receiver: String,
    pub dir: PathBuf,
    pub id: String,
    pub m: Value,
    pub job: Job,
    pub control: Control,
    pub leaf: String,
    pub init: Value,
    pub visits: Vec<Visit>,
    certificates: Value,
    files: BTreeMap<String, Input>,
}
pub struct Visit {
    pub step: Value,
    pub derived: Value,
    pub captured: Value,
}
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Input {
    bytes_utf8: String,
    device: u64,
    inode: u64,
    changed: (i64, i64),
    length: u64,
    sha256: String,
}
impl Input {
    fn read(p: &Path) -> Result<Self> {
        let bytes = system::read_file(p, 8 * MIB)?;
        let metadata = p.metadata()?;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            length: bytes.len() as u64,
            sha256: sha256(&bytes),
            bytes_utf8: String::from_utf8(bytes)?,
        })
    }
    fn check(&self, t: &Trial, v: &Value) -> Result<()> {
        let b = serde_json::to_vec(v)?;
        require!(
            self.bytes_utf8.as_bytes() == b
                && self.sha256 == sha256(&b)
                && self.length == b.len() as u64
                && self.device == t.plan.host.device
                && self.inode != 0,
            "worker input substituted"
        );
        Ok(())
    }
}
fn inputs(t: &mut Trial, dir: &Path, m: &Value) -> Result<BTreeMap<String, Input>> {
    let path = dir.join("inputs");
    let files: BTreeMap<String, Input> = t.event("inputs", |_| {
        let names = system::entries(&path)?;
        require!(
            names == PARTS.iter().map(|p| format!("{p}.json")).collect(),
            "unexpected worker input inventory"
        );
        PARTS
            .iter()
            .map(|name| {
                Ok((
                    name.to_string(),
                    Input::read(&path.join(format!("{name}.json")))?,
                ))
            })
            .collect()
    })?;
    require!(files.len() == PARTS.len(), "wrong worker inputs");
    for name in PARTS {
        files
            .get(name)
            .ok_or("missing worker input")?
            .check(t, &m[name])?;
    }
    Ok(files)
}

fn verify_material(t: &Trial, n: u64, m: &Value, branch: &str) -> Result<(Job, Control)> {
    let c = &t.contracts;
    let agent = format!("resident{n}");
    let dest = format!("receiver{n}");
    let v = &m["view"];
    let task = &m["task"];
    let event = "result.visit.2";
    let state = json!({"agent_id":agent,"branch_id":branch,"state_revision":5,"writer_epoch":2,
        "model_bundle_id":"reference.workspace.numeric.v1","config_digest":format!("sha256:{}",hash(&json!([REFERENCE,"OnePass",null]))?)});
    let identity = json!({"agent_id":agent,"branch_id":branch,"run_id":"delivery"});
    let suffix = &hash(&json!([identity, state, dest, event]))?[..32];
    let intent_id = format!("intent.{suffix}");
    let read_set =
        json!([{"resource_type":"body","resource_id":v["source_self_model_id"],"revision":5}]);
    let intent = json!({"communication_intent_id":intent_id,"source_state":state,"recipient_refs":[dest],"speech_act":"express_self_estimate",
        "selected_claims":[{"claim_id":"claim.energy","claim_kind":"self_estimate","content":CLAIM,"evidence_event_ids":[event],
        "belief_ids":[],"confidence":1.0,"epistemic_status":"self_estimate"}],"disclosure_level":"minimal",
        "style_constraints":["English. Say the selected first-person sentence verbatim."],"selected_memory_ids":[event],
        "verbal_report_view_id":v["verbal_report_view_id"],"expires_sim_time_ms":68000,"fact_policy":"evidence_bound_no_fabrication","may_change_core_state":false});
    let schema = c.schema_digest(OUTPUT)?;
    let reference = |id: &str, s: &str, val: &Value| -> Result<Value> {
        let raw = serde_json::to_vec(val)?;
        Ok(
            json!({"artifact_id":id,"schema_id":s,"schema_digest":schema,"digest":sha256(&raw),"byte_length":raw.len(),"media_type":"application/json"}),
        )
    };
    let expected = json!({"schema_version":2,"kind":"worker_task","record_id":format!("req.{suffix}"),"identity":identity,
        "source":{"source_id":"episode.publisher","source_boot_id":format!("pub.{suffix}"),"source_seq":1},"state":state,
        "clock":{"world_id":"reference.energy","world_epoch":1,"world_boot_id":"reference.energy.register","game_tick":2,
        "world_sim_time_ms":60000,"core_step":5,"sim_time_ms":60000,"received_at":task["clock"]["received_at"]},
        "task_id":format!("verbal.{suffix}"),"task_type":"verbalize","attempt_id":format!("attempt.{suffix}"),
        "embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,"expected_output_schema_id":OUTPUT,"expected_output_schema_digest":schema,
        "input_scope":"verbal_report_view","inputs":[reference("memory.view",VIEW,v)?,reference("memory.intent",INTENT,&intent)?],
        "read_set":read_set,"budget_ms":8000,"valid_until_sim_time_ms":68000,"model_artifact_id":MODEL_ID,"max_candidates":1,"rng_seed":42});
    let raw = serde_json::to_vec(task)?;
    let view = serde_json::to_vec(v)?;
    let claim = serde_json::to_vec(&intent)?;
    let job = Job::validate(c, &raw, &view, &claim)?;
    let control: Control =
        serde_json::from_value(c.validate_language_control(&serde_json::to_vec(&m["control"])?)?)?;
    job.check(&control)?;
    let fixed = json!({"task_sha256":sha256(&raw),"view_sha256":sha256(&view),"intent_sha256":sha256(&claim),
        "identity":identity,"state":state,"read_set":read_set,"task_id":expected["task_id"],"attempt_id":expected["attempt_id"],
        "communication_intent_id":intent_id,"recipient_refs":[dest],"model_artifact_id":MODEL_ID,
        "embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,"sim_ms":60000,"cancelled":false});
    require!(
        *m == json!({"id":format!("report.{suffix}"),"source_episode":m["source_episode"],"view":v,"intent":intent,
        "task":expected,"control":fixed,"prompt":job.prompt()?}),
        "material differs from fixed selection"
    );
    Ok((job, control))
}
fn certs(t: &mut Trial, dir: &Path) -> Result<Value> {
    let root = dir.join("keys");
    let certificates: Value = t.event("certificates", |_| {
        system::private_dir(&root)?;
        let mut out = json!({});
        for role in ["worker", "coordinator"] {
            let dest = root.join(role);
            system::private_dir(&dest)?;
            system::read_file(&dest.join(format!("{role}.key")), 4096)?;
            for file in ["ca", role] {
                let v =
                    String::from_utf8(system::read_file(&dest.join(format!("{file}.pem")), 8192)?)?;
                if !out[file].is_null() {
                    require!(out[file] == v, "different PKI root");
                }
                out[file] = json!(v);
            }
        }
        require!(
            system::read_file(&root.join("worker/coordinator.pem"), 8192)?
                == string(&out["coordinator"])?.as_bytes(),
            "wrong peer leaf"
        );
        Ok(out)
    })?;
    require_keys(&certificates, &["ca", "worker", "coordinator"])?;
    let mut set = BTreeSet::new();
    for key in ["ca", "worker", "coordinator"] {
        require!(set.insert(leaf(&certificates[key])?), "shared certificate");
    }
    Ok(certificates)
}
fn leaf(v: &Value) -> Result<String> {
    let pem = string(v)?;
    let der = CertificateDer::from_pem_slice(pem.as_bytes())?;
    require!(
        der.as_ref().len() > 100
            && pem.starts_with("-----BEGIN CERTIFICATE-----")
            && pem.trim_end().ends_with("-----END CERTIFICATE-----"),
        "invalid certificate"
    );
    Ok(sha256(der.as_ref()))
}

impl Life {
    pub fn prepare(t: &mut Trial, n: u64, init: Value) -> Result<Self> {
        let agent = format!("resident{n}");
        let publisher = format!("publisher{n}");
        let worker = format!("worker{n}");
        let receiver = format!("receiver{n}");
        let dir = t.path(&format!("work/{n}"));
        if !t.replay {
            mkdir(&dir)?;
            mkdir(&dir.join("worker"))?;
        }
        t.enroll(n)?;
        let branch = format!(
            "ws.{}",
            hash(&json!([REFERENCE, agent, "life", "OnePass", null]))?
        );
        let mut visits = vec![];
        for (req, rev) in [("visit.1", "3"), ("visit.2", "5")] {
            let step = t.cli("reference-run", ADMIN, &["step", &agent, "life", req])?;
            let derived = t.cli(
                "emo-workspace-core",
                ADMIN,
                &["derive", &agent, "life", "one-pass", rev],
            )?;
            require!(derived["derived_branch"] == branch, "wrong derived branch");
            let captured = t.cli(
                "episode-memory",
                ADMIN,
                &["capture", &agent, "life", "delivery", rev],
            )?;
            visits.push(Visit {
                step,
                derived,
                captured,
            });
        }
        let m = t.cli("episode-memory", &publisher, &["material", "5"])?;
        let (job, control) = verify_material(t, n, &m, &branch)?;
        let id = string(&m["id"])?.to_owned();
        let pki = t.run("examples/lab-pki", "", &[text(&dir.join("keys"))?])?;
        require!(
            pki.exit.stdout.is_empty() && pki.exit.stderr.is_empty(),
            "unexpected PKI output"
        );
        let certificates = certs(t, &dir)?;
        let leaf = leaf(&certificates["worker"])?;
        t.sql(
            "worker-rpc/sql/enroll",
            &[
                ("login", &worker),
                ("leaf", &leaf),
                ("agent", &agent),
                ("branch", &branch),
            ],
        )?;
        t.sql(
            "report-coordinator/sql/enroll",
            &[
                ("publisher", &publisher),
                ("worker", &worker),
                ("revision", "5"),
            ],
        )?;
        let report = t.run(
            "report-coordinator",
            &publisher,
            &["prepare", text(&dir.join("inputs"))?],
        )?;
        let files = inputs(t, &dir, &m)?;
        let l = Self {
            n,
            agent,
            branch,
            publisher,
            worker,
            receiver,
            dir,
            id,
            m,
            job,
            control,
            leaf,
            init,
            visits,
            certificates,
            files,
        };
        l.status(t, &report, 0, false)?;
        l.inspect(t, false)?;
        Ok(l)
    }
    pub fn inspect(&self, t: &mut Trial, issued: bool) -> Result<Report> {
        let r = t.run(
            "report-coordinator",
            &self.publisher,
            &["inspect", &self.id],
        )?;
        self.status(t, &r, if issued { 4 } else { 0 }, issued && self.n == 1)?;
        Ok(r)
    }
    pub fn check_files(&self, t: &mut Trial) -> Result<()> {
        require!(
            inputs(t, &self.dir, &self.m)? == self.files
                && certs(t, &self.dir)? == self.certificates,
            "key or input changed"
        );
        Ok(())
    }
    pub fn frozen(&self) -> Value {
        json!({"n":self.n,"agent":self.agent,"origin":"life","derived":self.branch,"publisher":self.publisher,
            "receiver":self.receiver,"worker":self.worker,"leaf":self.leaf,"material":self.m,"certificates":self.certificates,
            "inputs":self.dir.join("inputs"),"blobs":self.dir.join("blobs"),"files":self.files})
    }
    pub fn status(&self, t: &Trial, r: &Report, stage: u8, heard: bool) -> Result<Value> {
        let v = r.json()?;
        let mut want = json!({"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","id":self.id,"task_id":self.m["task"]["task_id"],
            "attempt_id":self.m["task"]["attempt_id"],"revision":5,"issued":stage>=1,"consumed":stage>=2,
            "observation":(stage>=3).then_some(if self.n==1{"eligible"}else{"advanced"}),
            "decision":(stage==4).then_some(if self.n==1{"offered"}else{"at_receive.advanced"}),
            "heard":heard,"cancellation":null,"cancel_rpc":null,"commit_ack":v["commit_ack"]});
        let end = audit::ack(t, r, &v["commit_ack"])?;
        if stage == 3 {
            let consumed = audit::ack(t, r, &v["consume_ack"])?;
            require!(consumed <= end, "dispatch ACK order");
            want["consume_ack"] = v["consume_ack"].clone();
        } else {
            require!(
                r.exit.stderr.is_empty(),
                "unexpected CLI error or second RPC"
            );
        }
        require!(v == want, "unexpected coordinator status");
        Ok(v)
    }
}
pub fn freeze(t: &mut Trial, lives: &[Life; 2]) -> Result<()> {
    let [a, b] = lives;
    require!(
        a.n == 1
            && b.n == 2
            && a.branch != b.branch
            && a.dir != b.dir
            && a.id != b.id
            && a.m["task"]["task_id"] != b.m["task"]["task_id"]
            && a.m["task"]["attempt_id"] != b.m["task"]["attempt_id"]
            && a.worker != b.worker
            && a.receiver != b.receiver,
        "shared publication scope"
    );
    let mut seen = BTreeSet::new();
    let mut inodes = BTreeSet::new();
    for l in lives {
        for name in ["ca", "worker", "coordinator"] {
            require!(
                seen.insert(leaf(&l.certificates[name])?),
                "reused key identity"
            );
        }
        for f in l.files.values() {
            require!(inodes.insert((f.device, f.inode)), "shared input file");
        }
        l.check_files(t)?;
    }
    let unique: bool = t.event("key-separation", |_| {
        let mut keys = BTreeSet::new();
        for l in lives {
            for name in ["worker", "coordinator"] {
                keys.insert(system::read_file(
                    &l.dir.join(format!("keys/{name}/{name}.key")),
                    4096,
                )?);
            }
        }
        Ok(keys.len() == 4)
    })?;
    require!(unique, "private keys reused");
    t.step("before-issue", json!([a.frozen(), b.frozen()]))
}
