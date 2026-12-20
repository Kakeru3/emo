use super::*;
use rustls_pki_types::{CertificateDer, pem::PemObject};

pub(super) struct Person {
    pub life: i64,
    pub label: &'static str,
    pub agent: String,
    pub publisher: Login,
    pub receiver: Login,
    pub actor: Login,
}

pub(super) struct Distribution {
    pub dir: PathBuf,
    pub worker: Login,
    pub leaf: String,
}

pub(super) struct Edition<'a> {
    pub person: &'a Person,
    pub rev: i64,
    pub m: Value,
    pub dist: Distribution,
}

impl Person {
    pub fn new(run: &Run, n: i64, label: &'static str) -> Result<Self> {
        let before = Snapshot::take(run, "before residence")?;
        let agent = format!("resident{n}");
        if n != 1 {
            run.cli(&run.owner, "reference-run", &["init", &agent, "life"])?
                .json()?;
        }
        let publisher = run.login(&format!("publisher{n}"))?;
        let receiver = run.login(&format!("receiver{n}"))?;
        let actor = run.login(&format!("actor{n}"))?;
        let speaker = run.login(&format!("speaker{n}"))?;
        run.sql(
            "report-coordinator/sql/series/life.sql",
            &[
                ("agent", &agent),
                ("actor", &actor.user),
                ("speaker", &speaker.user),
                ("publisher", &publisher.user),
                ("receiver", &receiver.user),
                ("branch", "life"),
                ("run", "delivery"),
            ],
        )?;
        let life:i64=run.owner.connect()?.query_one("SELECT life FROM emo_episode.lives WHERE agent=$1 AND branch='life' AND run='delivery'",&[&agent])?.get(0);
        run.evidence(json!({"case":label,"agent":agent,"life":life,"publisher":publisher.user,"receiver":receiver.user}))?;
        let installed = i64::from(n != 1);
        before.changes(
            run,
            "residence",
            &[
                "emo_episode.lives",
                "emo_episode.lives_life_seq",
                "emo_delivery.principals",
                "emo_store.agent_heads",
                "emo_store.core_frames",
                "emo_reference_world.registers",
            ],
            &[
                ("emo_episode.lives", 1),
                ("emo_delivery.principals", 4),
                ("emo_store.agent_heads", installed),
                ("emo_store.core_frames", installed),
                ("emo_reference_world.registers", installed),
            ],
        )?;
        Ok(Self {
            life,
            label,
            agent,
            publisher,
            receiver,
            actor,
        })
    }

    pub fn step(&self, run: &Run, rev: i64) -> Result<Value> {
        let previous = Snapshot::take(run, "before visit")?;
        let n = (rev - 1) / 2;
        let frame = run
            .cli(
                &run.owner,
                "reference-run",
                &["step", &self.agent, "life", &format!("visit.{n}")],
            )?
            .json()?;
        let s = &frame["snapshot"];
        assert_eq!(s["revision"], rev);
        assert_eq!(s["phase"], "settled");
        assert_eq!(s["mode"], "REFERENCE_ONLY");
        assert_eq!(s["observation"], json!({"sequence":n,"energy":900-n}));
        let ledger = &s["state_summary"]["value_state"];
        assert_eq!(ledger["weight_update_count"], 0);
        assert_eq!(ledger["total_unique_credited_outcomes"], n);
        assert_eq!(ledger["confirmed_outcome_count_since_update"], n);
        assert_eq!(
            ledger["axis_evidence_counts"],
            json!([n, 0, 0, 0, 0, 0, 0, 0])
        );
        run.evidence(
            json!({"life":self.life,"origin":rev,"frame":frame["frame_sha256"],"ledger":ledger}),
        )?;
        previous.changes(
            run,
            "visit",
            &[
                "emo_store.agent_heads",
                "emo_store.core_frames",
                "emo_store.input_journal",
                "emo_store.input_journal_ingest_seq_seq",
                "emo_store.applied_inputs",
                "emo_store.outbound_messages",
                "emo_store.dispatch_claims",
                "emo_store.dispatch_receipts",
                "emo_reference_world.receipts",
                "emo_reference_world.registers",
            ],
            &[
                ("emo_store.core_frames", 2),
                ("emo_store.input_journal", 2),
                ("emo_store.applied_inputs", 2),
                ("emo_store.outbound_messages", 1),
                ("emo_store.dispatch_claims", 1),
                ("emo_store.dispatch_receipts", 1),
                ("emo_reference_world.receipts", 1),
            ],
        )?;
        Ok(frame)
    }

    pub fn capture(&self, run: &Run, rev: i64) -> Result<Value> {
        run.cli(
            &run.owner,
            "episode-memory",
            &["capture", &self.agent, "life", "delivery", &rev.to_string()],
        )?
        .json()
    }

    pub fn advance(&self, run: &Run, rev: i64) -> Result<Edition<'_>> {
        self.prepare(run, rev, self.step(run, rev)?, None)
    }

    pub fn prepare(
        &self,
        run: &Run,
        rev: i64,
        frame: Value,
        existing: Option<Distribution>,
    ) -> Result<Edition<'_>> {
        let before = Snapshot::take(run, "before derive and capture")?;
        let ws = run
            .cli(
                &run.owner,
                "emo-workspace-core",
                &["derive", &self.agent, "life", "one-pass", &rev.to_string()],
            )?
            .json()?;
        let f = &ws["frame"];
        assert_eq!(f["profile"], "OnePass");
        assert_eq!(f["source"]["credits"], (rev - 1) / 2);
        assert_eq!(f["source"]["frame_sha256"], frame["frame_sha256"]);
        let capture = self.capture(run, rev)?;
        assert_eq!(capture["source"], rev);
        let m = run
            .cli(
                &self.publisher,
                "episode-memory",
                &["material", &rev.to_string()],
            )?
            .json()?;
        let branch = ws["derived_branch"].as_str().unwrap();
        assert_eq!(m["task"]["identity"]["branch_id"], branch);
        assert_eq!(m["task"]["state"]["state_revision"], rev);
        assert_eq!(m["intent"]["recipient_refs"], json!([self.receiver.user]));
        assert_eq!(m["control"]["cancellation_generation"], 0);
        let binding = i64::from(existing.is_none());
        let dist = match existing {
            Some(v) => v,
            None => Distribution::new(run, self, branch, rev)?,
        };
        save(&dist.dir.join("material.json"), &m)?;
        dist.enroll(run, self, rev)?;
        let edition = Edition {
            person: self,
            rev,
            m,
            dist,
        };
        let row=run.owner.connect()?.query_one("SELECT e.origin_writer,e.derived_writer,s.state_bytes,d.state_bytes,
           a.writer_epoch,b.writer_epoch,e.origin_sha,e.derived_sha,to_jsonb(e)::text FROM emo_delivery.enrollment e
           JOIN emo_store.agent_heads a ON (a.agent_id,a.branch_id,a.state_revision)=(e.agent,e.origin,e.revision)
           JOIN emo_store.agent_heads b ON (b.agent_id,b.branch_id,b.state_revision)=(e.agent,e.derived,e.revision)
           JOIN emo_store.core_frames s ON (s.agent_id,s.branch_id,s.revision,s.writer_epoch)=(e.agent,e.origin,e.revision,e.origin_writer)
           JOIN emo_store.core_frames d ON (d.agent_id,d.branch_id,d.revision,d.writer_epoch)=(e.agent,e.derived,e.revision,e.derived_writer)
           WHERE e.life=$1 AND e.revision=$2",&[&self.life,&rev])?;
        for i in 0..2 {
            let bytes: &[u8] = row.get(i + 2);
            assert_eq!(
                sha256(bytes),
                format!("sha256:{}", row.get::<_, &str>(i + 6))
            );
            assert_eq!(row.get::<_, i64>(i), row.get::<_, i64>(i + 4));
            let mut raw: Value = serde_json::from_slice(bytes)?;
            if i == 0 {
                assert!(
                    !raw.as_object_mut()
                        .unwrap()
                        .remove("core_postcard_hex")
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(raw, frame["snapshot"]);
            } else {
                assert_eq!(raw, *f);
                assert_eq!(
                    edition.m["task"]["state"]["writer_epoch"],
                    row.get::<_, i64>(1)
                );
            }
        }
        let registration: Value = serde_json::from_str(row.get(8))?;
        assert_eq!(registration["worker"], edition.dist.worker.user);
        assert_eq!(registration["leaf"], edition.dist.leaf);
        assert_eq!(registration["directory"], json!(edition.dist.dir));
        run.evidence(json!({"enrollment":registration,"capture":capture,"report":edition.id()}))?;
        before.changes(
            run,
            "derive capture enroll",
            &[
                "emo_store.agent_heads",
                "emo_store.core_frames",
                "emo_episode.views",
                "emo_episode.records",
                "emo_episode.records_ord_seq",
                "emo_rpc.bindings",
                "emo_delivery.enrollment",
            ],
            &[
                ("emo_store.core_frames", if rev == 3 { 3 } else { 2 }),
                ("emo_episode.views", 1),
                ("emo_episode.records", 2),
                ("emo_rpc.bindings", binding),
                ("emo_delivery.enrollment", 1),
            ],
        )?;
        let enrolled = Snapshot::take(run, "before prepare")?;
        let result = edition.prepare_cli(run)?.json()?;
        assert!(result["issued"] == false && result["id"] == edition.id());
        edition.distribution()?;
        enrolled.same(run, "prepared only")?;
        Ok(edition)
    }

    pub fn counts(&self, run: &Run, expected: [i64; 4]) -> Result<()> {
        let row = run.owner.connect()?.query_one(
            "SELECT (SELECT count(*) FROM emo_delivery.events WHERE life=$1),
         (SELECT count(*) FROM emo_delivery.retirements WHERE life=$1),
         (SELECT count(*) FROM emo_episode.candidates WHERE life=$1),
         (SELECT count(*) FROM emo_episode.receptions WHERE life=$1)",
            &[&self.life],
        )?;
        let actual = [0, 1, 2, 3].map(|i| row.get::<_, i64>(i));
        assert_eq!(actual, expected);
        run.evidence(json!({"life":self.life,"counts":["events","retirements","offers","receptions"],"expected":expected,"actual":actual}))
    }
}

impl Distribution {
    pub fn new(run: &Run, p: &Person, branch: &str, rev: i64) -> Result<Self> {
        let dir = run.root.join(format!("{}-{rev}", p.agent));
        fs::create_dir(&dir)?;
        let mut generate = run.command("examples/lab-pki");
        generate.arg(dir.join("keys"));
        run.launch(&mut generate, false)?.wait(true)?;
        let leaf =
            sha256(CertificateDer::from_pem_file(dir.join("keys/worker/worker.pem"))?.as_ref());
        let worker = run.login(&format!("worker{}v{rev}", p.life))?;
        run.sql(
            "worker-rpc/sql/enroll.sql",
            &[
                ("agent", &p.agent),
                ("branch", branch),
                ("login", &worker.user),
                ("leaf", &leaf),
            ],
        )?;
        Ok(Self { dir, leaf, worker })
    }

    pub fn enroll(&self, run: &Run, p: &Person, rev: i64) -> Result<()> {
        let digest = |name: &str| -> Result<_> {
            Ok(sha256(&fs::read(
                self.dir.join("keys/coordinator").join(name),
            )?))
        };
        run.sql(
            "report-coordinator/sql/series/enroll.sql",
            &[
                ("worker", &self.worker.user),
                ("publisher", &p.publisher.user),
                ("revision", &rev.to_string()),
                ("ca", &digest("ca.pem")?),
                ("coordinator", &digest("coordinator.pem")?),
                ("directory", self.dir.to_str().unwrap()),
            ],
        )
    }
}

impl Edition<'_> {
    pub fn path(&self, s: &str) -> String {
        self.dist.dir.join(s).to_str().unwrap().to_owned()
    }
    pub fn inputs(&self) -> String {
        self.path("inputs")
    }
    pub fn keys(&self) -> String {
        self.path("keys/coordinator")
    }
    pub fn id(&self) -> &str {
        self.m["id"].as_str().unwrap()
    }
    pub fn branch(&self) -> &str {
        self.m["task"]["identity"]["branch_id"].as_str().unwrap()
    }
    pub fn distribution(&self) -> Result<()> {
        assert_eq!(fs::read_dir(self.inputs())?.count(), 4);
        for part in contract::PARTS {
            assert_eq!(
                fs::read(self.path(&format!("inputs/{part}.json")))?,
                serde_json::to_vec(&self.m[part])?
            );
        }
        Ok(())
    }

    pub fn prepare_cli(&self, run: &Run) -> Result<Process> {
        run.cli(
            &self.person.publisher,
            PROGRAM,
            &["series", &self.rev.to_string(), "prepare", &self.inputs()],
        )
    }
    pub fn cli(&self, run: &Run, action: &str, rest: &[&str]) -> Result<Process> {
        let revision = self.rev.to_string();
        let mut args = vec!["series", &revision, action, self.id()];
        args.extend(rest);
        run.cli(&self.person.publisher, PROGRAM, &args)
    }
    pub fn ack(&self, p: Process) -> Result<Value> {
        let pid = p.pid();
        let v = p.json()?;
        assert_eq!(v["commit_ack"]["pid"], pid);
        assert!(v["commit_ack"]["at"].is_object());
        assert_eq!(v["mode"], "REFERENCE_ONLY");
        assert_eq!(v["qualification"], "NOT_QUALIFIED");
        assert_eq!(v["revision"], self.rev);
        assert_eq!(v["id"], self.id());
        for field in ["task_id", "attempt_id"] {
            assert_eq!(v[field], self.m["task"][field]);
        }
        if v.get("slot").is_some() {
            assert_eq!(v["slot_commit_ack"]["pid"], pid);
        }
        Ok(v)
    }
    pub fn op(&self, run: &Run, action: &str) -> Result<Value> {
        self.ack(self.cli(run, action, &[])?)
    }
    pub fn issue(&self, run: &Run) -> Result<Value> {
        let v = self.ack(self.cli(run, "issue", &[&self.inputs()])?)?;
        assert!(v["issued"] == true && v["consumed"] == false);
        Ok(v)
    }
    pub fn blocked(&self, run: &Run) -> Result<()> {
        let before = Snapshot::take(run, "before blocked issue")?;
        reject(
            run,
            self.cli(run, "issue", &[&self.inputs()])?,
            "series slot unavailable",
        )?;
        before.same(run, "blocked issue")
    }
    pub fn dispatch(&self, run: &Run, addr: &str) -> Result<Process> {
        self.cli(run, "dispatch", &[addr, &self.keys(), &self.path("blobs")])
    }
    pub fn selected<'a>(&self, c: &'a Contracts) -> Result<Session<'a>> {
        let mut db = self.person.publisher.connect()?;
        let row = db.query_one(
            "SELECT directory FROM emo_delivery.select_revision($1,false)",
            &[&self.rev],
        )?;
        assert_eq!(row.get::<_, &str>(0), self.dist.dir.to_str().unwrap());
        Ok(Session { db, c })
    }
    pub fn consume(&self, run: &Run, c: &Contracts) -> Result<Dispatch> {
        let (status, out) = self.selected(c)?.begin_delivery(self.id())?;
        let request = out.ok_or("missing consume grant")?;
        let (send, deadline) = request.send?;
        assert!(Instant::now() < deadline);
        assert_eq!(
            json!(request.timing)["consume_ack"],
            status["commit_ack"]["at"]
        );
        assert_eq!(
            send.request.payload_utf8_json,
            serde_json::to_vec(&self.m["task"])?
        );
        assert_eq!(
            send.request.payload_sha256,
            self.m["control"]["task_sha256"]
        );
        run.evidence(json!({"test_boundary":status,"dispatch":request.timing,"no_execute":true}))?;
        Ok(request.timing)
    }
    pub fn receive(&self, run: &Run, c: &Contracts, d: &Dispatch, span: bool) -> Result<Value> {
        let proposal = tests::proposal(c, &self.m, span)?;
        let reply = self.selected(c)?.finish_delivery(
            self.id(),
            Observation::from_wire(Ok(proposal)),
            d,
        )?;
        run.evidence(json!({"synthetic_receipt":reply,"span":span}))?;
        Ok(reply)
    }
}

pub(super) fn sql_rejection(run: &Run, outcome: Result<()>, reason: &str) -> Result<()> {
    let e = outcome
        .expect_err("expected registration rejection")
        .to_string();
    assert!(e.contains("exit status: 3"), "{e}");
    let path = run
        .root
        .join(format!("commands/{:04}.err", run.serial.get()));
    let err = fs::read_to_string(path)?;
    assert!(err.contains(reason), "{err}");
    run.evidence(json!({"registration_rejected":reason,"exit":3}))
}
