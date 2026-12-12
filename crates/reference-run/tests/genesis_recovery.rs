//! Cold public CLI transitions on an already adopted, disposable reference study.
use postgres::{Client, NoTls};
use serde_json::Value;
use std::{
    env,
    error::Error,
    fs,
    path::PathBuf,
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
struct Trial {
    url: String,
    agent: String,
    schema: String,
    journal: PathBuf,
    db: Client,
}
impl Trial {
    fn cli(&self, command: &str, branch: &str, args: &[&str]) -> Result<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_reference-run"))
            .env("EMO_DATABASE_URL", &self.url)
            .env("EMO_RESEARCH_JOURNAL", &self.journal)
            .args([command, &self.agent, branch])
            .args(args)
            .output()?)
    }
    fn ok(&self, cmd: &str, branch: &str, args: &[&str]) -> Result<Value> {
        let out = self.cli(cmd, branch, args)?;
        assert!(
            out.status.success(),
            "{} {}",
            cmd,
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    }
    fn refused(&self, cmd: &str, branch: &str, args: &[&str], reason: &str) -> Result<()> {
        let out = self.cli(cmd, branch, args)?;
        let msg = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && msg.contains(reason),
            "{cmd}: {msg}"
        );
        Ok(())
    }
    fn trips(&mut self) -> Result<i64> {
        Ok(self.db.query_one("SELECT coalesce(last_value,0) FROM pg_sequences WHERE schemaname=$1 AND sequencename='trips'", &[&self.schema])?.get(0))
    }
    fn interrupted(&mut self, cmd: &str, branch: &str, args: &[&str]) -> Result<()> {
        let n = self.trips()?;
        self.refused(cmd, branch, args, "db error")?;
        assert_eq!(
            self.trips()?,
            n + 1,
            "targeted PostgreSQL fault must actually fire"
        );
        Ok(())
    }
    fn fault(&mut self, branch: &str, stage: &str) -> Result<()> {
        self.db.execute(&format!("INSERT INTO {}.faults VALUES($1,$2,$3) ON CONFLICT(agent,branch) DO UPDATE SET stage=excluded.stage",self.schema),&[&self.agent,&branch,&stage])?;
        Ok(())
    }
    fn facts(&mut self, branch: &str) -> Result<Facts> {
        let row=self.db.query_one("SELECT
            (SELECT writer_epoch FROM emo_store.agent_heads WHERE agent_id=$1 AND branch_id=$2),
            (SELECT count(*) FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2),
            (SELECT sequence FROM emo_reference_world.registers WHERE agent=$1 AND branch=$2),
            (SELECT energy FROM emo_reference_world.registers WHERE agent=$1 AND branch=$2),
            (SELECT encode(digest,'hex') FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id=$2 AND record_id='research.enrollment'),
            (SELECT count(*) FROM emo_store.applied_inputs WHERE agent_id=$1 AND branch_id=$2 AND record_id='research.enrollment'),
            (SELECT count(*) FROM emo_store.outbound_messages WHERE agent_id=$1 AND branch_id=$2),
            (SELECT count(*) FROM emo_reference_world.receipts WHERE agent=$1 AND branch=$2)",&[&self.agent,&branch])?;
        let f = Facts {
            epoch: row.get(0),
            frames: row.get(1),
            sequence: row.get(2),
            energy: row.get(3),
            pin: row.get(4),
            applied: row.get(5),
        };
        assert_eq!((row.get::<_, i64>(6), row.get::<_, i64>(7)), (0, 0));
        println!("{branch}: {f:?}");
        Ok(f)
    }
}
#[derive(Debug, PartialEq, Eq)]
struct Facts {
    epoch: Option<i64>,
    frames: i64,
    sequence: Option<i64>,
    energy: Option<i32>,
    pin: Option<String>,
    applied: i64,
}

#[test]
#[ignore = "requires disposable EMO_TEST_DATABASE_URL with a real adopted EMO_RESEARCH_JOURNAL and EMO_RESEARCH_PROVIDER"]
fn original_genesis_survives_each_durable_boundary() -> Result<()> {
    let url = env::var("EMO_TEST_DATABASE_URL")?;
    let id = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let schema = format!("genesis_recovery_{id}");
    let journal = env::temp_dir().join(&schema);
    fs::create_dir(&journal)?;
    for file in fs::read_dir(env::var("EMO_RESEARCH_JOURNAL")?)? {
        let file = file?;
        if file.path().extension().is_some_and(|x| x == "json") {
            fs::copy(file.path(), journal.join(file.file_name()))?;
        }
    }
    let original = emo_online_head::journal::read(&journal, None)?;
    let mut t = Trial {
        db: Client::connect(&url, NoTls)?,
        agent: original.setup.fresh.agent.clone(),
        url,
        schema: schema.clone(),
        journal,
    };
    let anchored: bool = t
        .db
        .query_one(
            "SELECT relkind='v' FROM pg_catalog.pg_class WHERE oid='emo_store.core_frames'::regclass",
            &[],
        )?
        .get(0);
    let frame_table = if anchored {
        "emo_store.anchor_frames_v1"
    } else {
        "emo_store.core_frames"
    };
    // These faults interrupt only the named test scopes and the chosen transaction.
    t.db.batch_execute(&format!("CREATE SCHEMA {schema}; CREATE SEQUENCE {schema}.trips; CREATE TABLE {schema}.faults(agent text,branch text,stage text,PRIMARY KEY(agent,branch));
        CREATE FUNCTION {schema}.stop_core() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN IF EXISTS(SELECT FROM {schema}.faults WHERE agent=NEW.agent_id AND branch=NEW.branch_id AND stage=TG_ARGV[0]) THEN PERFORM nextval('{schema}.trips'); RAISE EXCEPTION 'test genesis boundary'; END IF; RETURN NEW; END $$;
        CREATE FUNCTION {schema}.stop_register() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN IF EXISTS(SELECT FROM {schema}.faults WHERE agent=NEW.agent AND branch=NEW.branch AND stage='register-commit') THEN PERFORM nextval('{schema}.trips'); RAISE EXCEPTION 'test genesis boundary'; END IF; RETURN NEW; END $$;
        CREATE TRIGGER {schema} BEFORE INSERT ON {frame_table} FOR EACH ROW EXECUTE FUNCTION {schema}.stop_core('frame');
        CREATE TRIGGER {schema} BEFORE INSERT ON emo_store.input_journal FOR EACH ROW EXECUTE FUNCTION {schema}.stop_core('input');
        CREATE CONSTRAINT TRIGGER {schema} AFTER INSERT ON emo_reference_world.registers DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION {schema}.stop_register();"))?;
    let ordinary = format!("ordinary-{id}");
    t.fault(&ordinary, "frame")?;
    t.interrupted("init", &ordinary, &[])?;
    t.fault(&ordinary, "off")?;
    let before = t.facts(&ordinary)?;
    assert_eq!(
        (before.frames, before.sequence, before.energy, &before.pin),
        (0, Some(0), Some(900), &None)
    );
    for scene in ["half-deficit", "standard"] {
        t.refused(
            "research-init",
            &ordinary,
            &[scene],
            "existing fixture register",
        )?;
        assert_eq!(t.facts(&ordinary)?, before);
    }
    t.refused("resume", &ordinary, &[], "not initialized")?;
    assert_eq!(t.ok("init", &ordinary, &[])?["commit_id"], "reference.init");
    assert_eq!(
        t.ok("resume", &ordinary, &[])?["commit_id"],
        "reference.init"
    );
    assert!(t.facts(&ordinary)?.pin.is_none());
    let no_pin = format!("no-enrollment-{id}");
    t.fault(&no_pin, "input")?;
    t.interrupted("research-init", &no_pin, &["half-deficit"])?;
    let before = t.facts(&no_pin)?;
    assert_eq!(
        (before.frames, before.sequence, before.pin),
        (0, None, None)
    );
    t.fault(&no_pin, "off")?;
    assert_eq!(t.ok("init", &no_pin, &[])?["commit_id"], "reference.init");

    let mut cases = Vec::new();
    for (stage, energy) in [("register-commit", None), ("frame", Some(400))] {
        let branch = format!("{stage}-{id}");
        t.fault(&branch, stage)?;
        t.interrupted("research-init", &branch, &["half-deficit"])?;
        t.fault(&branch, "off")?;
        let pinned = t.facts(&branch)?;
        assert!(pinned.pin.is_some());
        assert_eq!(
            (
                pinned.frames,
                pinned.energy,
                pinned.sequence,
                pinned.applied
            ),
            (0, energy, energy.map(|_| 0), 0)
        );
        t.refused("init", &branch, &[], "original profile")?;
        t.refused("research-init", &branch, &["standard"], "pinned branch")?;
        assert_eq!(t.facts(&branch)?, pinned);
        cases.push((branch, pinned));
    }
    // Only advance the test copy. Recovery must use the original saved prefix.
    emo_online_head::journal::control(
        &t.journal,
        original.now_ms + 1,
        Some(original.revision),
        emo_online_head::Event::Tick,
    )?;
    for (i, (branch, pinned)) in cases.into_iter().enumerate() {
        let result = if i == 0 {
            t.ok("resume", &branch, &[])?
        } else {
            t.ok("research-init", &branch, &["half-deficit"])?
        };
        assert_eq!(
            result["inputs"][0]["value"]["training_revision"],
            original.revision
        );
        assert_eq!(
            result["inputs"][0]["sha256"].as_str(),
            pinned.pin.as_deref()
        );
        assert_eq!(t.ok("resume", &branch, &[])?, result);
        assert_eq!(t.ok("research-init", &branch, &["half-deficit"])?, result);
        assert_eq!(t.ok("recompute", &branch, &["1"])?["matches"], true);
        let complete = t.facts(&branch)?;
        assert_eq!(
            (
                complete.frames,
                complete.sequence,
                complete.energy,
                complete.applied,
                complete.pin
            ),
            (1, Some(0), Some(400), 1, pinned.pin)
        );
    }
    let unknown = format!("never-opted-in-{id}");
    t.refused("resume", &unknown, &[], "not initialized")?;
    assert_eq!(t.facts(&unknown)?.epoch, None);
    // Preserve the two incompatible durable facts if restoring an already
    // affected R1 database. A different branch remains available for new work.
    let conflict = format!("historic-conflict-{id}");
    t.fault(&conflict, "register-commit")?;
    t.interrupted("research-init", &conflict, &["half-deficit"])?;
    t.fault(&conflict, "off")?;
    t.db.execute("INSERT INTO emo_reference_world.registers(agent,branch,sequence,energy) VALUES($1,$2,0,900)",&[&t.agent,&conflict])?;
    let historic = t.facts(&conflict)?;
    for cmd in ["resume", "research-init"] {
        let args: &[&str] = if cmd == "resume" {
            &[]
        } else {
            &["half-deficit"]
        };
        t.refused(cmd, &conflict, args, "differs from original genesis")?;
    }
    t.refused("init", &conflict, &[], "original profile")?;
    assert_eq!(t.facts(&conflict)?, historic);

    let advanced = format!("advanced-register-{id}");
    t.fault(&advanced, "frame")?;
    t.interrupted("init", &advanced, &[])?;
    t.fault(&advanced, "off")?;
    t.db.execute(
        "UPDATE emo_reference_world.registers SET sequence=1 WHERE agent=$1 AND branch=$2",
        &[&t.agent, &advanced],
    )?;
    let measured = t.facts(&advanced)?;
    t.refused("init", &advanced, &[], "differs from original genesis")?;
    assert_eq!(t.facts(&advanced)?, measured);
    t.db.batch_execute(&format!("DROP TRIGGER {schema} ON emo_store.input_journal; DROP TRIGGER {schema} ON {frame_table}; DROP TRIGGER {schema} ON emo_reference_world.registers; DROP SCHEMA {schema} CASCADE"))?;
    fs::remove_dir_all(t.journal)?;
    Ok(())
}
