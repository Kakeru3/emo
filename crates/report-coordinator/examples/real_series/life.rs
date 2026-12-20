//! T10d publication validation, parameterized by the settled visit. An
//! edition is a capability for a single revision of one shared history.
use super::*;
use language_worker::{Control, INTENT, Job, MODEL_ID, OUTPUT, VIEW};
use rustls_pki_types::{CertificateDer, pem::PemObject};
use std::os::unix::ffi::OsStrExt;

pub struct History {
    pub agent: String,
    pub branch: String,
    pub init: Value,
    pub steps: Vec<Value>,
    pub visits: Vec<Visit>,
}
pub struct Visit {
    pub derived: Value,
    pub captured: Value,
}
impl History {
    pub fn new(t: &mut Trial) -> Result<Self> {
        let agent = if t.plan.setup {
            format!(
                "seriescheck{}",
                &rawhash(text(&t.plan.dir)?.as_bytes())[..12]
            )
        } else {
            "seriesreal1".into()
        };
        let init = t.initialize(&agent)?;
        t.enroll(&agent)?;
        let branch = format!(
            "ws.{}",
            hash(&json!([REFERENCE, agent, "life", "OnePass", null]))?
        );
        Ok(Self {
            agent,
            branch,
            init,
            steps: vec![],
            visits: vec![],
        })
    }
    pub fn step(&mut self, t: &mut Trial) -> Result<()> {
        let k = self.steps.len() + 1;
        require!(k <= 3 && self.visits.len() + 1 == k, "unexpected advance");
        let report = t.cli(
            "reference-run",
            ADMIN,
            &["step", &self.agent, "life", &format!("visit.{k}")],
        )?;
        require!(
            report["snapshot"]["revision"] == 2 * k + 1
                && report["snapshot"]["agent"] == self.agent
                && report["snapshot"]["phase"] == "settled",
            "wrong settled visit"
        );
        self.steps.push(report);
        Ok(())
    }
    pub fn derive(&mut self, t: &mut Trial, revision: u64) -> Result<()> {
        require!(
            self.steps.len() == self.visits.len() + 1
                && revision == self.steps.len() as u64 * 2 + 1,
            "wrong derivation order"
        );
        let rev = &revision.to_string();
        let derived = t.cli(
            "emo-workspace-core",
            ADMIN,
            &["derive", &self.agent, "life", "one-pass", rev],
        )?;
        require!(
            derived["derived_branch"] == self.branch,
            "wrong derived branch"
        );
        let captured = t.cli(
            "episode-memory",
            ADMIN,
            &["capture", &self.agent, "life", "delivery", rev],
        )?;
        self.visits.push(Visit { derived, captured });
        Ok(())
    }
}

pub struct Life {
    pub n: u64,
    pub revision: u64,
    pub agent: String,
    pub branch: String,
    pub publisher: String,
    pub worker: String,
    pub dir: PathBuf,
    pub id: String,
    pub m: Value,
    pub job: Job,
    pub control: Control,
    pub leaf: String,
    pub ca: String,
    pub coordinator: String,
    certificates: Value,
    files: BTreeMap<String, Input>,
    pub closed: bool,
}
// Ephemeral private values are used only for in-process equality checks.
// No private bytes or hashes enter the ledger or the replay.
#[derive(Default)]
pub struct Keys(BTreeSet<Vec<u8>>);
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    path: PathBuf,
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
            path: p.into(),
            device: metadata.dev(),
            inode: metadata.ino(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            length: bytes.len() as u64,
            sha256: sha256(&bytes),
            bytes_utf8: String::from_utf8(bytes)?,
        })
    }
    pub(super) fn check(&self, path: &Path, device: u64, v: &Value) -> Result<()> {
        let b = serde_json::to_vec(v)?;
        require!(
            self.bytes_utf8.as_bytes() == b
                && self.sha256 == sha256(&b)
                && self.length == b.len() as u64
                && self.path.as_os_str() == path.as_os_str()
                && self.device == device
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
        files.get(name).ok_or("missing worker input")?.check(
            &path.join(format!("{name}.json")),
            t.plan.host.device,
            &m[name],
        )?;
    }
    Ok(files)
}

pub fn report_suffix(identity: &Value, state: &Value, dest: &str, event: &str) -> Result<String> {
    Ok(hash(&json!([identity, state, dest, event]))?[..32].to_owned())
}
fn verify_material(t: &Trial, revision: u64, m: &Value, h: &History) -> Result<(Job, Control)> {
    let c = &t.contracts;
    let agent = &h.agent;
    let branch = &h.branch;
    let k = (revision - 1) / 2;
    let ms = 30000 * k;
    let dest = "receiver1";
    let v = &m["view"];
    let task = &m["task"];
    let event = format!("result.visit.{k}");
    let state = json!({"agent_id":agent,"branch_id":branch,"state_revision":revision,"writer_epoch":k,
        "model_bundle_id":"reference.workspace.numeric.v1","config_digest":format!("sha256:{}",hash(&json!([REFERENCE,"OnePass",null]))?)});
    let identity = json!({"agent_id":agent,"branch_id":branch,"run_id":"delivery"});
    let suffix = report_suffix(&identity, &state, dest, &event)?;
    let intent_id = format!("intent.{suffix}");
    let read_set = json!([{"resource_type":"body","resource_id":v["source_self_model_id"],"revision":revision}]);
    let intent = json!({"communication_intent_id":intent_id,"source_state":state,"recipient_refs":[dest],"speech_act":"express_self_estimate",
        "selected_claims":[{"claim_id":"claim.energy","claim_kind":"self_estimate","content":CLAIM,"evidence_event_ids":[event],
        "belief_ids":[],"confidence":1.0,"epistemic_status":"self_estimate"}],"disclosure_level":"minimal",
        "style_constraints":["English. Say the selected first-person sentence verbatim."],"selected_memory_ids":[event],
        "verbal_report_view_id":v["verbal_report_view_id"],"expires_sim_time_ms":ms+8000,"fact_policy":"evidence_bound_no_fabrication","may_change_core_state":false});
    let schema = c.schema_digest(OUTPUT)?;
    let reference = |id: &str, s: &str, val: &Value| -> Result<Value> {
        let raw = serde_json::to_vec(val)?;
        Ok(
            json!({"artifact_id":id,"schema_id":s,"schema_digest":schema,"digest":sha256(&raw),"byte_length":raw.len(),"media_type":"application/json"}),
        )
    };
    let expected = json!({"schema_version":2,"kind":"worker_task","record_id":format!("req.{suffix}"),"identity":identity,
        "source":{"source_id":"episode.publisher","source_boot_id":format!("pub.{suffix}"),"source_seq":1},"state":state,
        "clock":{"world_id":"reference.energy","world_epoch":1,"world_boot_id":"reference.energy.register","game_tick":k,
        "world_sim_time_ms":ms,"core_step":revision,"sim_time_ms":ms,"received_at":task["clock"]["received_at"]},
        "task_id":format!("verbal.{suffix}"),"task_type":"verbalize","attempt_id":format!("attempt.{suffix}"),
        "embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,"expected_output_schema_id":OUTPUT,"expected_output_schema_digest":schema,
        "input_scope":"verbal_report_view","inputs":[reference("memory.view",VIEW,v)?,reference("memory.intent",INTENT,&intent)?],
        "read_set":read_set,"budget_ms":8000,"valid_until_sim_time_ms":ms+8000,"model_artifact_id":MODEL_ID,"max_candidates":1,"rng_seed":42});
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
        "embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,"sim_ms":ms,"cancelled":false});
    require!(
        *m == json!({"id":format!("report.{suffix}"),"source_episode":m["source_episode"],"view":v,"intent":intent,
        "task":expected,"control":fixed,"prompt":job.prompt()?}),
        "material differs from fixed selection"
    );
    Ok((job, control))
}

const USERS: [&str; 3] = ["coordinator", "guest", "worker"];
fn certs(t: &mut Trial, root: &Path) -> Result<Value> {
    let certificates: Value = t.event("certificates", |_| {
        require!(
            system::entries(root)? == USERS.map(String::from).into(),
            "unexpected PKI inventory"
        );
        let mut out = json!({});
        for role in USERS {
            let dest = root.join(role);
            let mut expected = BTreeSet::from([
                "ca.pem".into(),
                format!("{role}.pem"),
                format!("{role}.key"),
            ]);
            if role == "worker" {
                expected.insert("coordinator.pem".into());
            }
            require!(
                system::entries(&dest)? == expected,
                "unexpected credential inventory"
            );
            let private = dest.join(format!("{role}.key")).symlink_metadata()?;
            require!(
                private.is_file()
                    && private.nlink() == 1
                    && private.uid() == system::uid()
                    && private.mode() & 0o7777 == 0o600,
                "invalid key metadata"
            );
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
    require_keys(&certificates, &["ca", "coordinator", "guest", "worker"])?;
    certificate_set([&certificates])?;
    Ok(certificates)
}
pub fn certificate_set<'a>(values: impl IntoIterator<Item = &'a Value>) -> Result<()> {
    let mut seen = BTreeSet::new();
    for certs in values {
        for role in ["ca", "coordinator", "guest", "worker"] {
            require!(
                seen.insert(leaf(&certs[role])?),
                "reused credential identity"
            );
        }
    }
    Ok(())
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

fn key_separation(t: &mut Trial, dir: &Path, keys: &mut Keys) -> Result<()> {
    let unique: bool = t.event("key-separation", |_| {
        for role in USERS {
            let key = system::read_file(&dir.join(format!("keys/{role}/{role}.key")), 4096)?;
            if !key.starts_with(b"-----BEGIN PRIVATE KEY-----") || !keys.0.insert(key) {
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    require!(unique, "private key separation failed");
    Ok(())
}

pub fn rename_unused(from: &Path, to: &Path) -> Result<()> {
    let src = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let dst = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both absolute, NUL-terminated paths live for the syscall.
    // RENAME_NOREPLACE rejects any destination including dangling links.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            src.as_ptr(),
            libc::AT_FDCWD,
            dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Closure {
    from: PathBuf,
    to: PathBuf,
    before: (u64, u64),
    after: (u64, u64),
    absent: bool,
}
impl Life {
    pub fn prepare(t: &mut Trial, h: &History, revision: u64, keys: &mut Keys) -> Result<Self> {
        require!(
            matches!(revision, 3 | 5) && (h.visits.len() as u64) * 2 + 1 == revision,
            "wrong publication source"
        );
        let agent = h.agent.clone();
        let branch = h.branch.clone();
        let publisher = "publisher1".to_owned();
        let worker = format!("worker{revision}");
        let dir = t.path(&format!("work/{revision}"));
        if !t.replay {
            mkdir(&dir)?;
            mkdir(&dir.join("worker"))?;
            system::private_dir(&dir)?;
            require!(
                system::entries(&dir.join("worker"))?.is_empty(),
                "worker directory not empty"
            );
        }
        let rev = revision.to_string();
        let m = t.cli("episode-memory", &publisher, &["material", &rev])?;
        let (job, control) = verify_material(t, revision, &m, h)?;
        let id = string(&m["id"])?.to_owned();
        let pki = t.run("examples/lab-pki", "", &[text(&dir.join("keys"))?])?;
        require!(
            pki.exit.stdout.is_empty() && pki.exit.stderr.is_empty(),
            "unexpected PKI output"
        );
        let certificates = certs(t, &dir.join("keys"))?;
        key_separation(t, &dir, keys)?;
        let leaf = leaf(&certificates["worker"])?;
        let ca = sha256(string(&certificates["ca"])?.as_bytes());
        let coordinator = sha256(string(&certificates["coordinator"])?.as_bytes());
        t.create_login(&worker)?;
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
            "report-coordinator/sql/series/enroll",
            &[
                ("publisher", &publisher),
                ("worker", &worker),
                ("revision", &rev),
                ("directory", text(&dir)?),
                ("ca", &ca),
                ("coordinator", &coordinator),
            ],
        )?;
        Ok(Self {
            n: 1,
            revision,
            agent,
            branch,
            publisher,
            worker,
            dir,
            id,
            m,
            job,
            control,
            leaf,
            ca,
            coordinator,
            certificates,
            files: BTreeMap::new(),
            closed: false,
        })
    }
    pub fn inputs(&mut self, t: &mut Trial) -> Result<()> {
        require!(
            self.files.is_empty() && !self.closed,
            "inputs already frozen"
        );
        self.files = inputs(t, &self.dir, &self.m)?;
        Ok(())
    }
    pub fn check_files(&self, t: &mut Trial) -> Result<()> {
        let root = self.dir.join(if self.closed { "retained" } else { "keys" });
        require!(
            inputs(t, &self.dir, &self.m)? == self.files && certs(t, &root)? == self.certificates,
            "input or certificate changed"
        );
        if !t.replay {
            system::private_dir(&self.dir)?;
            require!(
                system::entries(&self.dir.join("worker"))?.is_empty(),
                "worker scratch not empty"
            );
            if self.closed {
                require!(
                    !system::entries(&self.dir)?.contains("keys"),
                    "restored obsolete key directory"
                );
            }
        }
        Ok(())
    }
    pub fn freeze(&self, t: &mut Trial, old: Option<&Life>) -> Result<()> {
        require!(
            !self.closed
                && self.n == 1
                && matches!((old.is_some(), self.revision), (false, 3) | (true, 5)),
            "wrong freeze order"
        );
        if let Some(a) = old {
            require!(
                a.closed
                    && a.revision == 3
                    && a.agent == self.agent
                    && a.branch == self.branch
                    && a.id != self.id
                    && a.dir != self.dir
                    && a.worker != self.worker
                    && a.m["source_episode"] != self.m["source_episode"]
                    && a.m["task"]["task_id"] != self.m["task"]["task_id"]
                    && a.m["task"]["attempt_id"] != self.m["task"]["attempt_id"],
                "mixed or reused publication scope"
            );
            certificate_set([&a.certificates, &self.certificates])?;
            a.check_files(t)?;
        }
        distinct_inputs(old.into_iter().chain([self]).flat_map(|l| l.files.values()))?;
        self.check_files(t)?;
        t.no_clients()?;
        t.step("frozen",json!({"n":self.n,"revision":self.revision,"agent":self.agent,"origin":"life","derived":self.branch,"publisher":self.publisher,"receiver":"receiver1","worker":self.worker,"leaf":self.leaf,"material":self.m,"certificates":self.certificates,"inputs":self.dir.join("inputs"),"blobs":self.dir.join("blobs"),"files":self.files}))
    }
    pub fn close(&mut self, t: &mut Trial) -> Result<()> {
        require!(!self.closed, "already closed");
        t.no_clients()?;
        self.check_files(t)?;
        // Disable lookup by the real login. Retain the redaction token
        // under an unreachable name for subsequent evidence scans and
        // uniqueness checks, even after the worker has been retired.
        let secret = t
            .logins
            .remove(&self.worker)
            .ok_or("worker login not active")?;
        require!(
            t.logins
                .insert(format!("#closed-{}", self.worker), secret)
                .is_none(),
            "worker closure repeated"
        );
        let from = self.dir.join("keys");
        let to = self.dir.join("retained");
        let result: Closure = t.event("close", |_| {
            system::private_dir(&self.dir)?;
            system::private_dir(&from)?;
            let id = |p: &Path| -> Result<_> {
                let m = p.symlink_metadata()?;
                Ok((m.dev(), m.ino()))
            };
            let before = id(&from)?;
            rename_unused(&from, &to)?;
            fs::File::open(&self.dir)?.sync_all()?;
            system::private_dir(&to)?;
            Ok(Closure {
                from: from.clone(),
                to: to.clone(),
                before,
                after: id(&to)?,
                absent: !system::entries(&self.dir)?.contains("keys"),
            })
        })?;
        require!(
            result.from == from
                && result.to == to
                && result.before == result.after
                && result.before.0 == t.plan.host.device
                && result.before.1 != 0
                && result.absent,
            "PKI closure not established"
        );
        self.closed = true;
        self.check_files(t)
    }
}

pub(super) fn distinct_inputs<'a>(files: impl IntoIterator<Item = &'a Input>) -> Result<()> {
    let mut seen = BTreeSet::new();
    for file in files {
        require!(seen.insert((file.device, file.inode)), "shared input file");
    }
    Ok(())
}
