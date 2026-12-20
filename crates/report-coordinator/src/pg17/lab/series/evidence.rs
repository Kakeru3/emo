use super::*;
use std::io::Read;

// The directory contains only business relations (including sequences). Keep
// identical binary COPY images once, and link observations by SHA-256.
pub(super) struct Snapshot(pub Value);

impl Snapshot {
    pub fn take(run: &Run, label: &str) -> Result<Self> {
        run.check()?;
        let path = run.root.join("relations");
        fs::create_dir_all(&path)?;
        let mut tables = json!({});
        let mut db = run.owner.connect()?;
        let mut tx = db
            .build_transaction()
            .read_only(true)
            .isolation_level(postgres::IsolationLevel::RepeatableRead)
            .start()?;
        for r in tx.query(
            "SELECT format('%I.%I',n.nspname,c.relname), c.relkind='S'
         FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
         WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
           AND c.relkind IN ('r','m','S') ORDER BY 1",
            &[],
        )? {
            let name: &str = r.get(0);
            let sequence: bool = r.get(1);
            let order = if sequence { "" } else { " ORDER BY ctid" };
            let mut raw = Vec::new();
            tx.copy_out(&format!(
                "COPY (SELECT * FROM {name}{order}) TO STDOUT (FORMAT binary)"
            ))?
            .read_to_end(&mut raw)?;
            let digest = sha256(&raw);
            let file = path.join(&digest[7..]);
            if file.try_exists()? {
                assert!(fs::read(&file)? == raw);
            } else {
                let mut f = fs::File::create_new(&file)?;
                f.write_all(&raw)?;
                f.sync_all()?;
            }
            let count: i64 = tx
                .query_one(&format!("SELECT count(*) FROM {name}"), &[])?
                .get(0);
            tables[name] = json!({"sha256":digest,"bytes":raw.len(),"rows":count});
            if sequence {
                let values =
                    tx.query_one(&format!("SELECT last_value,is_called FROM {name}"), &[])?;
                tables[name]["sequence"] = json!({"last_value":values.get::<_,i64>(0),"is_called":values.get::<_,bool>(1)});
            }
        }
        tx.commit()?;
        assert!(
            tables["emo_store.core_frames"].is_object()
                && tables["emo_delivery.events_seq_seq"].is_object()
        );
        run.evidence(json!({"snapshot":label,"tables":tables}))?;
        Ok(Self(tables))
    }

    // A permitted table may remain unchanged, e.g. when an issuance is
    // replayed. Verify stage counts and bytes independently below.
    pub fn only(&self, run: &Run, label: &str, allowed: &[&str]) -> Result<()> {
        self.changes(run, label, allowed, &[])
    }

    pub fn changes(
        &self,
        run: &Run,
        label: &str,
        allowed: &[&str],
        additions: &[(&str, i64)],
    ) -> Result<()> {
        let after = Self::take(run, label)?.0;
        let mut delta = Vec::new();
        assert_eq!(
            after.as_object().unwrap().len(),
            self.0.as_object().unwrap().len()
        );
        for (name, v) in self.0.as_object().unwrap() {
            if after[name] != *v {
                assert!(
                    allowed.contains(&name.as_str()),
                    "{label}: unexpected change to {name}"
                );
                delta.push(name);
            }
        }
        for &(name, n) in additions {
            assert_eq!(
                after[name]["rows"],
                self.0[name]["rows"].as_i64().unwrap() + n,
                "{label} {name}"
            );
            if n == 0 {
                assert_eq!(self.0[name], after[name]);
            }
        }
        run.evidence(json!({"verified":label,"allowed":allowed,"changed":delta,"expected_inserts":additions}))
    }

    pub fn same(&self, run: &Run, label: &str) -> Result<()> {
        self.only(run, label, &[])
    }
    pub fn reports(&self, run: &Run, label: &str, events: i64, retired: i64) -> Result<()> {
        self.changes(
            run,
            label,
            &[
                "emo_delivery.events",
                "emo_delivery.events_seq_seq",
                "emo_delivery.retirements",
            ],
            &[
                ("emo_delivery.events", events),
                ("emo_delivery.retirements", retired),
            ],
        )
    }

    // L has two visits but derives only the first settled revision. A..E
    // have 20 visits with both branches advanced and one capture per visit.
    pub fn totals(&self, run: &Run, series: bool) -> Result<()> {
        let choose = |old: i64, new: i64| if series { new } else { old };
        let people = choose(1, 12);
        let visits = choose(2, 20);
        let registrations = choose(1, 20);
        let messages = choose(2, 66);
        let records = choose(2, 42);
        let hearing = choose(0, 4);
        let mut target = BTreeMap::from([
            ("emo_store.schema_versions", 2),
            ("emo_store.agent_heads", 2 * people),
            ("emo_store.core_frames", choose(8, 104)),
            ("emo_store.input_journal", 2 * visits),
            ("emo_store.applied_inputs", 2 * visits),
            ("emo_store.outbound_messages", visits),
            ("emo_store.dispatch_claims", visits),
            ("emo_store.dispatch_receipts", visits),
            ("emo_store.dispatch_admissions", 0),
            ("emo_reference_world.receipts", visits),
            ("emo_reference_world.registers", people),
            ("emo_episode.lives", people),
            ("emo_episode.views", registrations),
            ("emo_episode.records", records),
            ("emo_episode.candidates", hearing),
            ("emo_episode.receptions", hearing),
            ("emo_episode.chat", 0),
            ("emo_rpc.bindings", registrations),
            ("emo_delivery.enrollment", registrations),
            ("emo_delivery.events", messages),
        ]);
        if series {
            target.insert("emo_delivery.principals", 4 * people);
            target.insert("emo_delivery.retirements", 7);
        }
        for (name, n) in &target {
            assert_eq!(self.0[*name]["rows"], *n, "{name}");
        }
        // Reject every additional business effect, including a call to a
        // normally idle sequence. Only the two known rejections consume IDs.
        let gaps = choose(0, 1);
        let sequences = BTreeMap::from([
            ("emo_episode.lives_life_seq", people + gaps),
            ("emo_delivery.events_seq_seq", messages + gaps),
            ("emo_episode.records_ord_seq", records),
            ("emo_store.input_journal_ingest_seq_seq", 2 * visits),
        ]);
        for (name, table) in self.0.as_object().unwrap() {
            if let Some(seq) = table.get("sequence") {
                let n = sequences.get(name.as_str()).copied().unwrap_or_default();
                assert_eq!(
                    seq,
                    &json!({"last_value":n.max(1),"is_called":n>0}),
                    "{name}"
                );
            } else if !target.contains_key(name.as_str()) {
                assert_eq!(table["rows"], 0, "{name}");
            }
        }
        for name in sequences.keys() {
            assert!(self.0[*name]["sequence"].is_object());
        }
        run.evidence(json!({"verified_totals":target,"expected_sequence_calls":sequences,"all_other_rows_and_calls":0}))
    }
}

impl Edition<'_> {
    pub fn events(&self, run: &Run) -> Result<Vec<Value>> {
        let mut events = Vec::new();
        let mut tx = BTreeSet::new();
        let rows=run.owner.connect()?.query("SELECT stage,body,payload,blob,encode(body_sha,'hex'),encode(payload_sha,'hex'),encode(blob_sha,'hex'),
         report,task,attempt,login::text,logged_at::text,seq,committed_by,cancel_id
         FROM emo_delivery.events WHERE life=$1 AND revision=$2 ORDER BY seq",&[&self.person.life,&self.rev])?;
        for row in rows {
            let stage: &str = row.get(0);
            let b = journal::body::decode(stage, row.get(1))?;
            assert_eq!(row.get::<_, &str>(7), self.id());
            for (col, name, key) in [
                (7, "report", "id"),
                (8, "task", "task_id"),
                (9, "attempt", "attempt_id"),
            ] {
                let id: &str = row.get(col);
                assert_eq!(b[name], id);
                if col > 7 {
                    assert_eq!(self.m["task"][key], id);
                }
            }
            assert_eq!(row.get::<_, &str>(10), self.person.publisher.user);
            assert_eq!(b["cancel_id"], json!(row.get::<_, Option<&str>>(14)));
            let xid: &str = row.get(13);
            assert!(tx.insert(xid.to_owned()));
            let mut entry = json!({"stage":stage,"seq":row.get::<_,i64>(12),"transaction":xid,"logged_at":row.get::<_,&str>(11),"body":b});
            for (col, name) in [(1, "body"), (2, "payload"), (3, "blob")] {
                let raw: Option<&[u8]> = row.get(col);
                let digest: Option<&str> = row.get(col + 3);
                assert_eq!(raw.is_some(), digest.is_some());
                if let Some(bytes) = raw {
                    let hash = sha256(bytes);
                    assert_eq!(hash, format!("sha256:{}", digest.unwrap()));
                    let path = self.dist.dir.join(format!("{stage}-{name}.bin"));
                    if path.try_exists()? {
                        assert!(fs::read(path)? == bytes);
                    } else {
                        fs::write(path, bytes)?;
                    }
                    entry[format!("{name}_sha256")] = json!(hash);
                    entry[format!("{name}_length")] = json!(bytes.len());
                    if stage == "issue" && col == 2 {
                        assert_eq!(b["request"]["material"], self.m);
                        assert_eq!(bytes, serde_json::to_vec(&self.m["task"])?);
                        assert_eq!(hash, self.m["control"]["task_sha256"]);
                    }
                    if stage == "receive" && col == 2 {
                        assert_eq!(b["observed"]["envelope"]["payload"]["sha256"], hash);
                    }
                }
            }
            events.push(entry);
        }
        Ok(events)
    }

    pub fn verify(
        &self,
        run: &Run,
        kind: &str,
        expected: &[&str],
        decision: Option<&str>,
        basis: Option<&str>,
    ) -> Result<Value> {
        let status = self.op(run, "inspect")?;
        let events = self.events(run)?;
        let stages = events
            .iter()
            .map(|e| e["stage"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(stages, expected);
        assert_eq!(status["decision"], json!(decision));
        assert_eq!(status["issued"], !events.is_empty());
        assert_eq!(status["consumed"], expected.contains(&"consume"));
        assert_eq!(status["slot"]["retirement"]["basis"], json!(basis));
        if basis.is_some() {
            let t = &status["slot"]["retirement"];
            assert_eq!(t["facts"]["events"].as_array().unwrap().len(), events.len());
            assert_eq!(t["login"], self.person.publisher.user);
            assert_eq!(t["report"], self.id());
            assert_eq!(t["task"], self.m["task"]["task_id"]);
            assert_eq!(t["attempt"], self.m["task"]["attempt_id"]);
            assert_eq!(t["revision"], self.rev);
            assert_eq!(t["life"], self.person.life);
            for (index, row) in events.iter().enumerate() {
                let fact = &t["facts"]["events"][index];
                for key in ["stage", "seq", "transaction"] {
                    assert_eq!(fact[key], row[key]);
                }
                assert_ne!(row["transaction"], t["committed_by"]);
                for field in ["body", "payload", "blob"] {
                    assert_eq!(
                        fact[field].as_str(),
                        row[format!("{field}_sha256")].as_str().map(|s| &s[7..])
                    );
                }
            }
        }
        if let Some(first) = events.first() {
            let window = &first["body"]["window"];
            let ns = |sample: &Value| {
                assert_eq!(window["start"]["domain"], sample["domain"]);
                sample["ns"].as_u64().unwrap()
            };
            let end = window["end_ns"].as_u64().unwrap();
            let mut last = ns(&window["start"]);
            assert_eq!(end - last, 8_000_000_000);
            let mut consumed = None;
            let mut cancelled = None;
            for event in &events {
                let b = &event["body"];
                if event["stage"] == "cancel_rpc" {
                    let n = &b["notification"];
                    let cancel = cancelled.unwrap();
                    if b["acknowledged"] == false {
                        if b["reason"] == clock::INVALID {
                            assert!(cancel >= end);
                        } else {
                            assert_eq!(
                                b["reason"],
                                "wrong route or public certificate for this revision"
                            );
                        }
                        assert!(ns(&n["cancel_ack"]) >= cancel);
                        assert_eq!(n["deadline"], "not_reached");
                        continue;
                    }
                    assert!([cancel, ns(&n["cancel_ack"]), ns(&n["deadline"]["read"])].is_sorted());
                    assert!(ns(&n["deadline"]["read"]) < end);
                    continue;
                }
                let now = ns(&b["check"]["at"]);
                assert!(last <= now);
                last = now;
                match event["stage"].as_str().unwrap() {
                    "cancel" => cancelled = Some(now),
                    "consume" => {
                        assert!(now < end);
                        consumed = Some(now);
                    }
                    "receive" => {
                        let d = &b["dispatch"];
                        let deadline = ns(&d["deadline"]["read"]);
                        assert!(
                            [
                                consumed.unwrap(),
                                ns(&d["consume_ack"]),
                                ns(&d["submission"]),
                                ns(&d["submission_ack"]),
                                deadline,
                                now
                            ]
                            .is_sorted()
                        );
                        assert!(deadline < end);
                        assert_eq!(b["reason"], status["observation"]);
                    }
                    "decide" => {
                        assert_eq!(b["reason"], status["decision"]);
                        if b["reason"] == "offered" {
                            assert!(now < end);
                        }
                        if b["reason"] == clock::INVALID {
                            assert!(now >= end);
                        }
                    }
                    _ => {}
                }
            }
        }
        let report = json!({"case":self.person.label,"kind":kind,"agent":self.person.agent,"life":self.person.life,"revision":self.rev,
          "id":self.id(),"expected":{"stages":expected,"decision":decision,"basis":basis},"actual":events,"status":status});
        run.evidence(report.clone())?;
        Ok(report)
    }
}
