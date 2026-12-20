use super::*;
use lab::{Lab, Login, Process, save};
use rustls_pki_types::{CertificateDer, pem::PemObject};
use std::os::unix::process::CommandExt;
use std::{io::Read, process::Stdio};

/// All application storage except delivery itself and the two permitted
/// episode effects. The latter are checked independently row by row.
pub fn snapshot(db: &mut Client) -> Result<Value> {
    let mut v = json!({});
    let mut tx = db
        .build_transaction()
        .read_only(true)
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .start()?;
    for r in tx.query(
        "SELECT format('%I.%I',n.nspname,c.relname),c.relkind='S'
         FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
         WHERE n.nspname !~ '^pg_' AND n.nspname NOT IN ('information_schema','emo_delivery')
           AND NOT (n.nspname='emo_episode' AND c.relname IN ('candidates','receptions'))
           AND c.relkind IN ('r','m','S') ORDER BY 1",
        &[],
    )? {
        let name: &str = r.get(0);
        let order = if r.get(1) { "" } else { "ORDER BY ctid" };
        let mut raw = Vec::new();
        tx.copy_out(&format!(
            "COPY (SELECT * FROM {name} {order}) TO STDOUT (FORMAT binary)"
        ))?
        .read_to_end(&mut raw)?;
        v[name] = json!({"length":raw.len(),"sha256":sha256(&raw)});
    }
    tx.commit()?;
    assert!(
        v["emo_store.core_frames"].is_object() && v["emo_reference_world.receipts"].is_object()
    );
    Ok(v)
}

pub struct Life {
    dispatch: std::cell::OnceCell<Dispatch>,
    pub agent: String,
    pub dir: PathBuf,
    pub publisher: Login,
    pub worker: Login,
    pub receiver: Login,
    pub actor: Login,
    pub material: Value,
    pub life: i64,
    pub leaf: String,
    pub baseline: Value,
}

// Verify recorded nanoseconds directly on the owner's raw rows. A held
// delivery may overlap cancellation or recovery in another process.
fn verify_timestamps(events: &[Value]) {
    let window = &events[0]["body"]["window"];
    let start = &window["start"];
    let ns = |sample: &Value| {
        assert_eq!(sample["domain"], start["domain"]);
        sample["ns"].as_u64().unwrap()
    };
    let end = window["end_ns"].as_u64().unwrap();
    assert_eq!(end - ns(start), 8_000_000_000);
    let mut previous = ns(start);
    let mut consume = None;
    let mut cancel = None;
    for row in events {
        let b = &row["body"];
        if row["stage"] == "cancel_rpc" {
            let proof = &b["notification"];
            let ack = ns(&proof["cancel_ack"]);
            let deadline = ns(&proof["deadline"]["read"]);
            assert!(cancel.unwrap() <= ack && ack <= deadline && deadline < end);
            continue;
        }
        let current = ns(&b["check"]["at"]);
        if let Some(first) = b.get("tentative") {
            let measured = ns(&first["at"]);
            assert!(previous <= measured && measured <= current && measured < end);
        }
        assert!(previous <= current);
        previous = current;
        match row["stage"].as_str().unwrap() {
            "consume" => consume = Some(current),
            "cancel" => cancel = Some(current),
            "receive" => {
                let proof = &b["dispatch"];
                let deadline = ns(&proof["deadline"]["read"]);
                let chain = [
                    consume.unwrap(),
                    ns(&proof["consume_ack"]),
                    ns(&proof["submission"]),
                    ns(&proof["submission_ack"]),
                    deadline,
                    current,
                ];
                assert!(chain.is_sorted() && deadline < end);
            }
            "decide" if b["reason"] == "offered" => {
                assert!(b.get("tentative").is_none() && current < end);
            }
            _ => {}
        }
    }
}

impl Life {
    pub fn new(lab: &Lab, n: i64, label: &str) -> Result<Self> {
        lab.monitor()?;
        let dir = lab.root.join(format!("{n:02}-{label}"));
        fs::create_dir(&dir)?;
        let agent = format!("resident{n}");
        if n != 1 {
            lab.cli(&lab.owner, "reference-run", &["init", &agent, "life"])?
                .json()?;
        }
        let publisher = lab.login(&format!("publisher{n}"))?;
        let actor = lab.login(&format!("actor{n}"))?;
        let worker = lab.login(&format!("worker{n}"))?;
        let receiver = lab.login(&format!("receiver{n}"))?;
        let speaker = lab.login(&format!("speaker{n}"))?;
        lab.sql(
            "episode-memory/sql/enroll.sql",
            &[
                ("actor", &actor.user),
                ("receiver", &receiver.user),
                ("publisher", &publisher.user),
                ("speaker", &speaker.user),
                ("agent", &agent),
                ("branch", "life"),
                ("run", "delivery"),
            ],
        )?;
        let frame = lab
            .cli(
                &lab.owner,
                "reference-run",
                &["step", &agent, "life", "visit.1"],
            )?
            .json()?;
        assert!(frame["snapshot"]["revision"] == 3 && frame["snapshot"]["phase"] == "settled");
        let ws = lab
            .cli(
                &lab.owner,
                "emo-workspace-core",
                &["derive", &agent, "life", "one-pass", "3"],
            )?
            .json()?;
        assert!(
            ws["frame"]["profile"] == "OnePass"
                && ws["frame"]["source"]["credits"] == 1
                && ws["frame"]["source"]["frame_sha256"] == frame["frame_sha256"]
        );
        lab.cli(
            &lab.owner,
            "episode-memory",
            &["capture", &agent, "life", "delivery", "3"],
        )?
        .json()?;
        let material = lab
            .cli(&publisher, "episode-memory", &["material", "3"])?
            .json()?;
        save(&dir.join("material.json"), &material)?;
        let mut c = lab.command("examples/lab-pki");
        c.arg(dir.join("keys"));
        lab.launch(&mut c, false)?.wait(true)?;
        let leaf =
            sha256(CertificateDer::from_pem_file(dir.join("keys/worker/worker.pem"))?.as_ref());
        let branch = ws["derived_branch"].as_str().unwrap();
        assert_eq!(material["task"]["identity"]["branch_id"], branch);
        lab.sql(
            "worker-rpc/sql/enroll.sql",
            &[
                ("login", &worker.user),
                ("leaf", &leaf),
                ("agent", &agent),
                ("branch", branch),
            ],
        )?;
        lab.sql(
            "report-coordinator/sql/enroll.sql",
            &[
                ("worker", &worker.user),
                ("publisher", &publisher.user),
                ("revision", "3"),
            ],
        )?;
        let mut db = lab.owner.connect()?;
        let row=db.query_one(
          "SELECT e.life,e.origin_writer,e.derived_writer,s.state_bytes,d.state_bytes,e.origin_sha,e.derived_sha,
                  a.writer_epoch,b.writer_epoch,a.state_revision,b.state_revision
           FROM emo_delivery.enrollment e
           JOIN emo_store.core_frames s ON (s.agent_id,s.branch_id,s.revision)=(e.agent,e.origin,e.revision)
           JOIN emo_store.core_frames d ON (d.agent_id,d.branch_id,d.revision)=(e.agent,e.derived,e.revision)
           JOIN emo_store.agent_heads a ON (a.agent_id,a.branch_id)=(e.agent,e.origin)
           JOIN emo_store.agent_heads b ON (b.agent_id,b.branch_id)=(e.agent,e.derived)
           WHERE e.agent=$1 AND s.writer_epoch=e.origin_writer AND d.writer_epoch=e.derived_writer",
            &[&agent])?;
        let life: i64 = row.get(0);
        // Case 23 shares case 1's real PG restart. Preserve existing
        // resident numbers, recording the independent DB sequence as well.
        assert_eq!(
            life,
            match n {
                23 => 2,
                2..=22 => n + 1,
                _ => n,
            }
        );
        for col in 1..=2 {
            let raw: &[u8] = row.get(col + 2);
            assert_eq!(
                sha256(raw),
                format!("sha256:{}", row.get::<_, &str>(col + 4))
            );
            assert_eq!(row.get::<_, i64>(col), row.get::<_, i64>(col + 6));
            assert_eq!(row.get::<_, i64>(col + 8), 3);
            let compare = if col == 1 {
                &frame["snapshot"]
            } else {
                &ws["frame"]
            };
            let mut stored = serde_json::from_slice::<Value>(raw)?;
            if col == 1 {
                // reference-run::render removes the private binary from stdout.
                let code = stored
                    .as_object_mut()
                    .unwrap()
                    .remove("core_postcard_hex")
                    .unwrap();
                assert!(!code.as_str().unwrap().is_empty());
                assert_eq!(frame["frame_sha256"], row.get::<_, &str>(col + 4));
            }
            assert_eq!(stored, *compare);
        }
        assert_ne!(row.get::<_, i64>(1), row.get::<_, i64>(2));
        assert_eq!(
            material["task"]["state"]["writer_epoch"],
            row.get::<_, i64>(2)
        );
        let baseline = snapshot(&mut db)?;
        let name = if n == 1 {
            "before-peer-enrollment.json"
        } else {
            "before.json"
        };
        save(&dir.join(name), &baseline)?;
        let this = Self {
            dispatch: std::cell::OnceCell::new(),
            agent,
            dir,
            publisher,
            worker,
            receiver,
            actor,
            material,
            life,
            leaf,
            baseline,
        };
        let prepared = lab
            .cli(
                &this.publisher,
                "report-coordinator",
                &["prepare", &this.inputs()],
            )?
            .json()?;
        assert!(prepared["issued"] == false && prepared["id"] == this.id());
        assert_eq!(fs::read_dir(this.inputs())?.count(), 4);
        for field in contract::PARTS {
            assert_eq!(
                fs::read(this.dir.join(format!("inputs/{field}.json")))?,
                serde_json::to_vec(&this.material[field])?
            );
        }
        lab.evidence(json!({"case":label,"case_number":n,"life":life,"report":this.id(),"task_sha256":this.material["control"]["task_sha256"],
            "origin_sha":frame["frame_sha256"],"origin_epoch":row.get::<_,i64>(1),"derived_epoch":row.get::<_,i64>(2),"leaf":this.leaf}))?;
        Ok(this)
    }
    pub fn id(&self) -> &str {
        self.material["id"].as_str().unwrap()
    }
    pub fn inputs(&self) -> String {
        self.dir.join("inputs").to_str().unwrap().to_string()
    }
    pub fn keys(&self) -> String {
        self.dir
            .join("keys/coordinator")
            .to_str()
            .unwrap()
            .to_string()
    }
    pub fn session<'a>(&self, c: &'a Contracts) -> Result<Session<'a>> {
        Ok(Session {
            db: self.publisher.connect()?,
            c,
        })
    }
    pub fn cli(&self, lab: &Lab, action: &str, rest: &[&str]) -> Result<Process> {
        let mut args = vec![action, self.id()];
        args.extend(rest);
        lab.cli(&self.publisher, "report-coordinator", &args)
    }
    pub fn issue(&self, lab: &Lab) -> Result<()> {
        let ack = self.cli(lab, "issue", &[&self.inputs()])?.json()?;
        assert!(ack["issued"] == true && ack["consumed"] == false);
        Ok(())
    }
    pub fn consume(&self, c: &Contracts) -> Result<()> {
        let mut s = self.session(c)?;
        let (status, delivery) = s.begin_delivery(self.id())?;
        let delivery = delivery.ok_or("competing dispatch")?;
        let (submission, _) = delivery.send?;
        assert_eq!(
            json!(delivery.timing)["consume_ack"],
            status["commit_ack"]["at"]
        );
        self.dispatch
            .set(delivery.timing)
            .map_err(|_| "duplicate consume")?;
        assert_eq!(
            submission.request.payload_sha256,
            self.material["control"]["task_sha256"]
        );
        Ok(())
    }
    pub fn receive(&self, c: &Contracts, span: bool) -> Result<Value> {
        let observation = Observation::from_wire(Ok(tests::proposal(c, &self.material, span)?));
        self.record(c, observation)
    }
    pub fn record(&self, c: &Contracts, observation: Observation) -> Result<Value> {
        self.session(c)?.finish_delivery(
            self.id(),
            observation,
            self.dispatch.get().ok_or("missing dispatch")?,
        )
    }
    pub fn advance(&mut self, lab: &Lab) -> Result<()> {
        assert_eq!(self.baseline, snapshot(&mut lab.owner.connect()?)?);
        let result = lab
            .cli(
                &lab.owner,
                "reference-run",
                &["step", &self.agent, "life", "visit.2"],
            )?
            .json()?;
        self.verify_advance(lab, result)
    }
    pub fn verify_advance(&mut self, lab: &Lab, result: Value) -> Result<()> {
        assert!(result["snapshot"]["revision"] == 5 && result["snapshot"]["phase"] == "settled");
        let mut db = lab.owner.connect()?;
        let row=db.query_one("SELECT a.state_revision,b.state_revision FROM emo_store.agent_heads a
          JOIN emo_delivery.enrollment e ON (a.agent_id,a.branch_id)=(e.agent,e.origin)
          JOIN emo_store.agent_heads b ON (b.agent_id,b.branch_id)=(e.agent,e.derived) WHERE life=$1",&[&self.life])?;
        assert_eq!((row.get::<_, i64>(0), row.get::<_, i64>(1)), (5, 3));
        self.baseline = snapshot(&mut db)?;
        save(&self.dir.join("after-core.json"), &self.baseline)?;
        lab.evidence(
            json!({"advanced":self.life,"origin":5,"derived":3,"frame_sha":result["frame_sha256"]}),
        )
    }
    pub fn writer(&mut self, lab: &Lab, derived: bool) -> Result<()> {
        assert_eq!(self.baseline, snapshot(&mut lab.owner.connect()?)?);
        let branch = if derived {
            self.material["task"]["state"]["branch_id"]
                .as_str()
                .unwrap()
        } else {
            "life"
        };
        lab.owner.replace_writer(&self.agent, branch)?;
        let mut db = lab.owner.connect()?;
        let row = db.query_one(
            "SELECT state_revision,writer_epoch FROM emo_store.agent_heads
            WHERE agent_id=$1 AND branch_id=$2",
            &[&self.agent, &branch],
        )?;
        assert_eq!(row.get::<_, i64>(0), 3);
        assert_eq!(row.get::<_, i64>(1), if derived { 2 } else { 3 });
        self.baseline = snapshot(&mut db)?;
        save(&self.dir.join("after-writer.json"), &self.baseline)?;
        lab.evidence(json!({"writer_change":self.life,"branch":branch,"revision":3,"writer":row.get::<_,i64>(1)}))
    }
    pub fn guarded(&self, lab: &Lab) -> Result<(Process, String)> {
        let work = self.dir.join("work");
        fs::create_dir(&work)?;
        let mut c = lab.command("worker-rpc");
        c.env_clear()
            .current_dir(&work)
            .env("HOME", &work)
            .env("TMPDIR", &work)
            .args([
                "guarded",
                "--listen",
                "127.0.0.1:0",
                "--port",
                "56533",
                "--database",
                "postgres",
                "--login",
                &self.worker.user,
            ])
            .arg("--socket")
            .arg(lab.root.join("s"))
            .arg("--inputs")
            .arg(self.inputs())
            .arg("--blobs")
            .arg(self.dir.join("blobs"))
            .arg("--keys")
            .arg(self.dir.join("keys/worker"))
            .arg("--model")
            .arg(work.join("absent.gguf"))
            .arg("--llama-completion")
            .arg(work.join("absent-exe"))
            .stdin(Stdio::piped());
        // SAFETY: Linux close_range is a syscall with scalar arguments. It
        // only sets FD_CLOEXEC in the forked child, preserving the stdio
        // pipes and the command's pre-exec error reporting descriptor.
        unsafe {
            c.pre_exec(|| {
                if libc::close_range(3, u32::MAX, libc::CLOSE_RANGE_CLOEXEC as i32) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        assert_eq!(fs::read_dir(&work)?.count(), 0);
        let mut p = lab.launch(&mut c, false)?;
        self.worker.authorize_guarded(&mut p)?;
        let deadline = Instant::now() + Duration::from_secs(12);
        let addr = loop {
            p.ensure_alive()?;
            let s = fs::read_to_string(&p.stdout)?;
            if s.ends_with('\n') {
                break s
                    .trim()
                    .strip_prefix("listening ")
                    .ok_or("unexpected guarded stdout")?
                    .to_owned();
            }
            if Instant::now() > deadline {
                return Err("guarded listener not ready".into());
            }
            sleep(Duration::from_millis(10));
        };
        assert!(addr.starts_with("127.0.0.1:"));
        let evt: Value = serde_json::from_slice(&fs::read(&p.stderr)?)?;
        assert!(
            evt["event"] == "worker_role_verified"
                && evt["pid"] == p.pid()
                && evt["leaf"] == self.leaf
                && evt["agent"] == self.agent
                && evt["branch"] == self.material["task"]["state"]["branch_id"]
                && evt["login"] == self.worker.user
        );
        let mut db = lab.owner.connect()?;
        let live = loop {
            let count: i64 = db
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity WHERE usename::text=$1",
                    &[&self.worker.user],
                )?
                .get(0);
            if count == 0 || Instant::now() > deadline {
                break count;
            }
            sleep(Duration::from_millis(10));
        };
        assert_eq!(live, 0);
        lab.evidence(json!({"guarded":evt,"address":addr,"active_worker_db_connections":live}))?;
        Ok((p, addr))
    }

    pub fn events(&self, lab: &Lab) -> Result<Vec<Value>> {
        let mut events = vec![];
        let mut txids = std::collections::BTreeSet::new();
        for row in lab.owner.connect()?.query("SELECT stage,body,payload,blob,encode(body_sha,'hex'),
            encode(payload_sha,'hex'),encode(blob_sha,'hex'),report,task,attempt,login::text,logged_at::text,seq,committed_by,
            octet_length(body),octet_length(payload),octet_length(blob),cancel_id
            FROM emo_delivery.events WHERE life=$1 ORDER BY seq",&[&self.life])? {
            let stage:&str=row.get(0);
            let b:Value=serde_json::from_slice(row.get(1))?;
            assert_eq!(row.get::<_,&str>(7),self.id());
            assert_eq!(row.get::<_,&str>(8),self.material["task"]["task_id"]);
            assert_eq!(row.get::<_,&str>(9),self.material["task"]["attempt_id"]);
            assert_eq!(row.get::<_,&str>(10),self.publisher.user);
            assert_eq!(b["cancel_id"], json!(row.get::<_,Option<&str>>(17)));
            let mut evidence=json!({"stage":stage,"seq":row.get::<_,i64>(12),"logged_at":row.get::<_,&str>(11),"body":b});
            let xid:&str=row.get(13);
            assert!(txids.insert(xid.to_owned()));
            evidence["xid"]=json!(xid);
            for (col,field) in [(1,"body"),(2,"payload"),(3,"blob")] {
                let raw = row.get::<_,Option<&[u8]>>(col);
                let length = row.get::<_,Option<i32>>(col + 13);
                assert_eq!(length.map(|n| n as usize), raw.map(<[u8]>::len));
                assert_eq!(row.get::<_,Option<&str>>(col+3).is_some(),raw.is_some());
                if let Some(raw)=raw {
                    let digest=sha256(raw);
                    assert_eq!(digest,format!("sha256:{}",row.get::<_,&str>(col+3)));
                    let path=self.dir.join(format!("{stage}-{field}.bin"));
                    if path.try_exists()? {assert_eq!(fs::read(&path)?,raw);} else {fs::write(&path,raw)?;}
                    evidence[format!("{field}_sha256")]=json!(digest);
                    evidence[format!("{field}_length")]=json!(length);
                    if stage=="issue" && col==2 {
                        assert_eq!(raw,serde_json::to_vec(&self.material["task"])?);
                        assert_eq!(b["request"]["material"],self.material);
                        assert_eq!(digest,self.material["control"]["task_sha256"]);
                    }
                }
            }
            events.push(evidence);
        }
        Ok(events)
    }
    pub fn counts(&self, lab: &Lab) -> Result<(i64, i64)> {
        let row = lab.owner.connect()?.query_one(
            "SELECT (SELECT count(*) FROM emo_episode.candidates WHERE life=$1),
           (SELECT count(*) FROM emo_episode.receptions WHERE life=$1)",
            &[&self.life],
        )?;
        Ok((row.get(0), row.get(1)))
    }
    pub fn finish(&self, lab: &Lab, reason: &str, stages: &[&str]) -> Result<()> {
        let status = self.cli(lab, "inspect", &[])?.json()?;
        assert_eq!(status["decision"], reason);
        let events = self.events(lab)?;
        let actual = events
            .iter()
            .map(|e| e["stage"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(actual, stages);
        verify_timestamps(&events);
        let decision = events
            .iter()
            .find(|e| e["stage"] == "decide")
            .ok_or("missing decision")?;
        assert_eq!(decision["body"]["reason"], reason);
        let offered = i64::from(reason == "offered");
        assert_eq!(self.counts(lab)?, (offered, offered));
        let after = snapshot(&mut lab.owner.connect()?)?;
        save(&self.dir.join("after.json"), &after)?;
        assert_eq!(after, self.baseline);
        save(&self.dir.join("journal.json"), &json!(events))?;
        lab.evidence(
            json!({"finished":self.life,"stages":stages,"verified":status,"offers":offered,
            "receptions":offered,"unchanged_tables":after.as_object().unwrap().len()}),
        )?;
        lab.monitor()
    }
}
