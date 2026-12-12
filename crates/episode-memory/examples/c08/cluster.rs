//! Each paired history gets a fresh, private Unix-socket-only cluster.
use crate::Result;
use emo_contracts::sha256;
use postgres::{Client, NoTls, error::SqlState};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

pub struct Cluster {
    root: TempDir,
    work: TempDir,
    pg: PathBuf,
    bins: PathBuf,
    running: bool,
}

fn private_dir() -> Result<TempDir> {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    // pg_ctl passes its -o argument to a shell. The socket and conninfo
    // formats must agree on the same literal, private directory.
    let path = dir.path();
    if !path.is_absolute()
        || !path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(b))
    {
        return Err("use an absolute TMPDIR with simple path components".into());
    }
    Ok(dir)
}

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(format!(
            "{:?} failed ({}) {}",
            cmd.get_program(),
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(out.stdout)
}
impl Cluster {
    pub fn fresh() -> Result<Self> {
        let mut cluster = Self {
            root: private_dir()?,
            work: private_dir()?,
            pg: fs::canonicalize(env::var("EMO_C08_PG_BIN")?)?,
            bins: env::current_exe()?
                .ancestors()
                .nth(2)
                .ok_or("missing debug path")?
                .to_owned(),
            running: false,
        };
        run(cluster.tool("initdb").args([
            "-D",
            "data",
            "-U",
            "owner",
            "-A",
            "trust",
            "--no-locale",
            "-E",
            "UTF8",
        ]))?;
        assert_eq!(
            fs::read_to_string(cluster.path().join("data/PG_VERSION"))?.trim(),
            "17"
        );
        cluster.start()?;
        cluster.core(&["init", "resident", "life"])?;
        cluster.db("owner")?.batch_execute("CREATE ROLE actor LOGIN; CREATE ROLE publisher LOGIN; CREATE ROLE speaker LOGIN; CREATE ROLE receiver LOGIN; CREATE ROLE annotator LOGIN; CREATE ROLE observer LOGIN")?;
        for file in [
            "observer/annotation/install",
            "post-reflection/sql/install",
            "episode-memory/sql/install",
        ] {
            cluster.install(file, &[])?;
        }
        cluster.install(
            "episode-memory/sql/enroll",
            &[
                "actor=actor",
                "publisher=publisher",
                "speaker=speaker",
                "receiver=receiver",
            ],
        )?;
        cluster.install(
            "observer/annotation/grant",
            &["login=annotator", "author=author.1", "writer=true"],
        )?;
        cluster.install(
            "observer/annotation/grant",
            &["login=observer", "author=reader.1", "writer=false"],
        )?;
        Ok(cluster)
    }
    pub fn path(&self) -> &Path {
        self.root.path()
    }
    fn tool(&self, name: &str) -> Command {
        let mut cmd = Command::new(self.pg.join(name));
        cmd.env_clear().current_dir(self.path());
        cmd
    }
    fn start(&mut self) -> Result<()> {
        let opts = format!(
            "-k {} -p 55478 -c listen_addresses=''",
            self.path().display()
        );
        run(self
            .tool("pg_ctl")
            .args(["-D", "data", "-l", "pg.log", "-o", &opts, "-w", "start"]))?;
        self.running = true;
        Ok(())
    }
    pub fn stop(&mut self) -> Result<()> {
        if self.running {
            run(self
                .tool("pg_ctl")
                .args(["-D", "data", "-m", "fast", "-w", "stop"]))?;
            self.running = false;
        }
        Ok(())
    }
    pub fn restart(&mut self) -> Result<()> {
        self.stop()?;
        self.start()
    }
    fn url(&self, role: &str) -> String {
        format!(
            "host={} port=55478 dbname=postgres user={role}",
            self.path().display()
        )
    }
    pub fn db(&self, role: &str) -> Result<Client> {
        Ok(Client::connect(&self.url(role), NoTls)?)
    }
    fn install(&self, script: &str, vars: &[&str]) -> Result<()> {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../{script}.sql"));
        let mut cmd = self.tool("psql");
        cmd.args([
            "-Xq",
            "-d",
            &self.url("owner"),
            "-v",
            "ON_ERROR_STOP=1",
            "-v",
            "agent=resident",
            "-v",
            "branch=life",
            "-v",
            "run=c08",
        ]);
        for var in vars {
            cmd.args(["-v", var]);
        }
        run(cmd.arg("-f").arg(file))?;
        Ok(())
    }
    fn cli(&self, role: &str, bin: &str, args: &[&str]) -> Result<Value> {
        let mut cmd = Command::new(self.bins.join(bin));
        cmd.env_clear()
            .env("EMO_DATABASE_URL", self.url(role))
            .env("TMPDIR", self.work.path())
            .current_dir(self.work.path())
            .args(args);
        Ok(serde_json::from_slice(
            &run(&mut cmd).map_err(|e| format!("{bin} {}: {e}", args[0]))?,
        )?)
    }
    pub fn episode(&self, role: &str, args: &[&str]) -> Result<Value> {
        self.cli(role, "episode-memory", args)
    }
    pub fn core(&self, args: &[&str]) -> Result<Value> {
        self.cli("owner", "reference-run", args)
    }
    pub fn ws(&self, cmd: &str, profile: &str, rev: &str) -> Result<Value> {
        self.cli(
            "owner",
            "emo-workspace-core",
            &[cmd, "resident", "life", profile, rev],
        )
    }
    pub fn capture(&self, rev: &str) -> Result<Value> {
        self.episode("owner", &["capture", "resident", "life", "c08", rev])
    }
    pub fn annotate(&self, digest: &str, marker: &str) -> Result<Value> {
        self.install(
            "observer/annotation/register",
            &["rev=5", &format!("digest={digest}")],
        )?;
        let appended:String=self.db("annotator")?.query_one(
            "SELECT emo_annotation.append('resident','life','c08',5,$1,'13d0c0d0-feee-49b4-bbbb-946e4c068f43','a3fdd7a7-7391-400d-a584-981528321010',$2,$2,0.75,NULL)::text",
            &[&digest,&marker])?.get(0);
        let read: String = self
            .db("observer")?
            .query_one(
                "SELECT payload::text FROM emo_annotation.my_notes WHERE revision=5",
                &[],
            )?
            .get(0);
        assert_eq!(appended, read);
        let note: Value = serde_json::from_str(&read)?;
        assert_eq!(note["label_text"], marker);
        assert_eq!(note["explanation"], marker);
        assert_eq!(note["evidence_refs"][0], format!("sha256:{digest}"));
        assert_eq!(note["used_as_training_target_by_default"], false);
        let mut denied = vec![];
        for role in ["actor", "publisher"] {
            for relation in ["notes", "my_notes"] {
                let err = self
                    .db(role)?
                    .query(&format!("SELECT * FROM emo_annotation.{relation}"), &[])
                    .unwrap_err();
                assert_eq!(err.code(), Some(&SqlState::INSUFFICIENT_PRIVILEGE));
                denied.push(format!("{role}.{relation}"));
            }
        }
        Ok(json!({"note":note,"denied_42501":denied}))
    }
    pub fn counts(&self) -> Result<[i64; 2]> {
        let row=self.db("owner")?.query_one("SELECT (SELECT count(*) FROM emo_episode.candidates),(SELECT count(*) FROM emo_episode.receptions)",&[])?;
        Ok([row.get(0), row.get(1)])
    }
    // Include every row and column in every persistent Core/world table,
    // even tables that happen to be empty in this trial.
    pub fn snapshot(&self, life_only: bool) -> Result<Value> {
        let mut db = self.db("owner")?;
        let mut state = json!({});
        for row in db.query("SELECT schemaname,tablename FROM pg_tables WHERE schemaname IN ('emo_store','emo_reference_world') ORDER BY 1,2",&[])? {
            let schema:String=row.get(0);
            let table:String=row.get(1);
            let filter=if life_only && matches!(table.as_str(),"core_frames"|"agent_heads"){
                "WHERE branch_id='life' OR branch_id=$1"
            } else {""};
            let query=format!("SELECT count(*), coalesce(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text)::text,'[]') FROM {schema}.{table} t {filter}");
            let row=if filter.is_empty(){db.query_one(&query,&[])?}else{
                let branch:String=db.query_one("SELECT branch_id FROM emo_store.agent_heads WHERE branch_id<>'life' AND state_revision=5",&[])?.get(0);
                db.query_one(&query,&[&branch])?
            };
            state[format!("{schema}.{table}")]=json!({"count":row.get::<_,i64>(0),"sha256":sha256(row.get::<_,String>(1).as_bytes())});
        }
        assert_eq!(
            state["emo_store.core_frames"]["count"],
            if life_only { 10 } else { 18 }
        );
        for table in [
            "emo_reference_world.receipts",
            "emo_store.dispatch_receipts",
            "emo_store.outbound_messages",
        ] {
            assert_eq!(state[table]["count"], 2);
        }
        let weights=self.core(&["inspect","resident","life","5"])?["snapshot"]["state_summary"]["value_state"]["learned_weights"].clone();
        assert_eq!(
            weights.as_array().ok_or("missing learned weights")?.len(),
            8
        );
        let ledger = self.episode("owner", &["credit", "resident", "life", "5"])?;
        assert_eq!(ledger["credited"], 2);
        assert_eq!(
            ledger["journal"].as_array().ok_or("missing journal")?.len(),
            2
        );
        assert_eq!(
            ledger["measurement_owners"]
                .as_array()
                .ok_or("missing measurements")?
                .len(),
            2
        );
        Ok(json!({"tables":state,"learned_weights":weights,"credits":ledger}))
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        if self.stop().is_err() {
            eprintln!("could not stop private PG cluster")
        }
    }
}
