use crate::probes;
use emo_contracts::sha256;
use postgres::{Client, NoTls};
use rustls_pki_types::{CertificateDer, pem::PemObject};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    time::Instant,
};
use worker_rpc::Result;

fn read(p: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(p)?)?)
}
fn save(p: &Path, content: &Value) -> Result<()> {
    fs::write(p, serde_json::to_vec(content)?)?;
    Ok(())
}
fn snapshot(db: &mut Client) -> Result<Value> {
    let mut hashes = json!({});
    let mut tx = db
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    for row in tx.query("SELECT format('%I.%I',n.nspname,c.relname),c.relkind='S' FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' AND c.relkind IN ('r','m','S') ORDER BY 1",&[])?{
        let name:&str=row.get(0);
        let order=if row.get(1){""}else{"ORDER BY ctid"};
        let mut bytes=Vec::new();
        tx.copy_out(&format!("COPY (SELECT * FROM {name} {order}) TO STDOUT (FORMAT binary)"))?.read_to_end(&mut bytes)?;
        hashes[name]=json!({"size":bytes.len(),"hash":sha256(&bytes)});
    }
    tx.commit()?;
    Ok(hashes)
}
fn unchanged(db: &mut Client, root: &Path, name: &str) -> Result<()> {
    let now = snapshot(db)?;
    save(&root.join(format!("tables-{name}.json")), &now)?;
    assert!(
        now == read(&root.join("tables-before.json"))?,
        "application rows changed after {name}"
    );
    Ok(())
}
pub fn reopen(dir: &Path) -> Result<()> {
    let mut db = Client::connect(&std::env::var("EMO_DATABASE_URL")?, NoTls)?;
    unchanged(&mut db, dir, "restart")
}
fn evidence(dir: &Path, receipt: &Value) -> Result<()> {
    writeln!(
        fs::File::options()
            .append(true)
            .create(true)
            .open(dir.join("events.jsonl"))?,
        "{receipt}"
    )?;
    Ok(())
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Trial<'a> {
    dir: &'a Path,
    bin: &'a Path,
    model: &'a Path,
    exe: &'a Path,
    tmp: &'a Path,
}
impl Trial<'_> {
    fn worker(&self, keys: &str, diagnostic: bool) -> Command {
        let run = self.dir;
        let mut cmd = if diagnostic {
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.arg("probe");
            c
        } else {
            let mut c = Command::new(self.bin.join("worker-rpc"));
            c.arg("guarded");
            c
        };
        cmd.env_clear()
            .current_dir(run.join("work"))
            .env("TMPDIR", self.tmp)
            .env("HOME", run.join("work"))
            .args([
                "--listen",
                "127.0.0.1:0",
                "--database",
                "postgres",
                "--login",
                "verbal_worker",
                "--socket",
            ])
            .arg(run.join("s"))
            .args(["--port", "56533", "--inputs"])
            .arg(run.join("inputs"))
            .arg("--blobs")
            .arg(run.join("blobs"))
            .arg("--keys")
            .arg(run.join(keys).join("worker"))
            .arg("--model")
            .arg(self.model)
            .arg("--llama-completion")
            .arg(self.exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        cmd
    }
    fn reject(
        &self,
        db: &mut Client,
        keys: &str,
        password: &str,
        case: &str,
        why: &str,
    ) -> Result<()> {
        let mut cmd = self.worker(keys, false);
        if case == "ambient" {
            cmd.env("EMO_DATABASE_URL", "deliberately-absent");
        }
        let mut p = cmd.stderr(Stdio::piped()).spawn()?;
        writeln!(p.stdin.take().unwrap(), "{password}")?;
        let until = Instant::now() + std::time::Duration::from_secs(8);
        while p.try_wait()?.is_none() {
            if Instant::now() >= until {
                p.kill()?;
                p.wait()?;
                return Err("expected worker rejection before bind".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let out = p.wait_with_output()?;
        let error = String::from_utf8(out.stderr)?;
        assert_eq!(out.status.code(), Some(1), "guard {case}");
        assert!(
            out.stdout.is_empty() && error.contains(why),
            "{case}: {error}"
        );
        assert!(!self.dir.join("blobs").exists());
        evidence(self.dir, &json!({"guard":case,"code":1,"reason":why}))?;
        unchanged(db, self.dir, case)
    }
    fn submit(&self, addr: &str, role: &str) -> Result<std::process::Output> {
        Ok(Command::new(self.bin.join("worker-rpc"))
            .env_clear()
            .args(["submit", "--address", addr, "--keys"])
            .arg(self.dir.join("keys").join(role))
            .args(["--timeout-ms", "8000", "--identity", role, "--inputs"])
            .arg(self.dir.join("inputs"))
            .arg("--blobs")
            .arg(self.dir.join("blobs"))
            .output()?)
    }
}

pub fn trial(dir: &Path, bin: &Path, model: &Path, exe: &Path) -> Result<()> {
    let volatile = tempfile::Builder::new()
        .prefix("emo-owner-")
        .tempdir_in("/dev/shm")?;
    let fixture = Trial {
        tmp: volatile.path(),
        dir,
        bin,
        model,
        exe,
    };
    let mut db = Client::connect(&std::env::var("EMO_DATABASE_URL")?, NoTls)?;
    // Only grant the negative-control column privilege inside the private lab cluster.
    let local: bool = db.query_one(
        "SELECT current_setting('data_directory')=$1 AND current_setting('unix_socket_directories')=$2
         AND current_setting('port')='56533' AND current_setting('listen_addresses')=''
         AND current_database()='postgres' AND system_user='scram-sha-256:emo_admin'",
        &[&dir.join("store").to_str().ok_or("invalid PG path")?, &dir.join("s").to_str().ok_or("invalid socket path")?])?.get(0);
    assert!(local);
    let mut password = String::new();
    std::io::stdin().read_line(&mut password)?;
    let password = password.trim_end();
    let anchored: bool = db
        .query_one(
            "SELECT relkind='v' FROM pg_class WHERE oid='emo_store.core_frames'::regclass",
            &[],
        )?
        .get(0);
    assert_eq!(anchored, dir.ends_with("anchored-v1"));
    let binding = db.query_one(
        "SELECT login::text,agent,branch,leaf FROM emo_rpc.bindings",
        &[],
    )?;
    let leaf = sha256(CertificateDer::from_pem_file(dir.join("keys/worker/worker.pem"))?.as_ref());
    assert_eq!(binding.get::<_, &str>(0), "verbal_worker");
    assert_eq!(binding.get::<_, &str>(3), leaf);
    let material = read(&dir.join("material.json"))?;
    let task = &material["task"];
    let source = &task["state"];
    assert_eq!(source["agent_id"], binding.get::<_, &str>(1));
    assert_eq!(source["branch_id"], binding.get::<_, &str>(2));
    assert_eq!(source["state_revision"], 3);
    let workspace = read(&dir.join("workspace3.json"))?;
    assert_eq!(source["branch_id"], workspace["derived_branch"]);
    let frame=db.query_one("SELECT state_bytes,writer_epoch FROM emo_store.core_frames WHERE agent_id='resident' AND branch_id=$1 AND revision=3",&[&binding.get::<_,&str>(2)])?;
    assert_eq!(source["writer_epoch"], frame.get::<_, i64>(1));
    let ws: Value = serde_json::from_slice(frame.get(0))?;
    assert!(ws == workspace["frame"]);
    let src = &ws["source"];
    let digest=db.query_one("SELECT encode(sha256(state_bytes),'hex') FROM emo_store.core_frames WHERE agent_id='resident' AND branch_id='life' AND revision=3",&[])?;
    assert_eq!(src["frame_sha256"], digest.get::<_, &str>(0));
    assert_eq!(src["credits"], 1);
    let original=db.query_one("SELECT id,encode(sha256(entry),'hex') FROM emo_episode.records WHERE ord=1 AND kind='observed' AND available=3",&[])?;
    assert_eq!(material["source_episode"], original.get::<_, &str>(0));
    for folder in ["inputs", "work"] {
        fs::create_dir(dir.join(folder))?;
    }
    for name in ["task", "view", "intent", "control"] {
        let bytes = serde_json::to_vec(&material[name])?;
        if name != "control" {
            assert_eq!(
                material["control"][format!("{name}_sha256")],
                sha256(&bytes)
            );
        }
        fs::write(dir.join(format!("inputs/{name}.json")), bytes)?;
    }
    let offset = probes::coordinate(&mut db)?;
    let probes = probes::cases(anchored, offset)?;
    save(&dir.join("tables-before.json"), &snapshot(&mut db)?)?;
    evidence(
        dir,
        &json!({"profile":if anchored{"anchored-v1"}else{"raw"},"state":source,"source_digest":src["frame_sha256"],"episode_digest":original.get::<_,&str>(1),"offset":offset,"leaf":leaf}),
    )?;
    for probe in &probes {
        evidence(dir, &probe.preflight(&mut db, offset)?)?;
    }
    let bad = "worker role or scope failed ownership guard";
    fixture.reject(
        &mut db,
        "keys",
        "intentionally-invalid",
        "bad-password",
        "database authentication failed",
    )?;
    fixture.reject(&mut db, "keys", password, "ambient", "clean environment")?;
    fixture.reject(&mut db, "other", password, "foreign-leaf", bad)?;
    let mut wrong = material["control"].clone();
    wrong["identity"]["branch_id"] = json!("other");
    wrong["state"]["branch_id"] = json!("other");
    let control = dir.join("inputs/control.json");
    save(&control, &wrong)?;
    fixture.reject(&mut db, "keys", password, "foreign-scope", bad)?;
    save(&control, &material["control"])?;
    let prior: bool = db
        .query_one(
            "SELECT has_any_column_privilege('verbal_worker','emo_store.agent_heads','UPDATE')",
            &[],
        )?
        .get(0);
    assert!(!prior);
    db.batch_execute("GRANT UPDATE(state_revision) ON emo_store.agent_heads TO verbal_worker")?;
    let rejected = fixture.reject(&mut db, "keys", password, "column-grant", bad);
    db.batch_execute("REVOKE UPDATE(state_revision) ON emo_store.agent_heads FROM verbal_worker")?;
    rejected?;
    // Check the ordinary process and certificate configuration, then start
    // the diagnostic worker with the same launch gate and login.
    {
        let mut ready = Server(
            fixture
                .worker("keys", false)
                .stderr(fs::File::create(dir.join("ready.log"))?)
                .spawn()?,
        );
        writeln!(ready.0.stdin.take().unwrap(), "{password}")?;
        let mut line = String::new();
        BufReader::new(ready.0.stdout.take().unwrap()).read_line(&mut line)?;
        assert!(line.starts_with("listening 127.0.0.1:"));
        evidence(dir, &json!({"ready":true,"pid":ready.0.id()}))?;
    }
    unchanged(&mut db, dir, "ready")?;
    let mut cmd = fixture.worker("keys", true);
    if anchored {
        cmd.arg("--anchored");
    }
    let mut child = Server(
        cmd.arg("--offset")
            .arg(offset.to_string())
            .stderr(fs::File::create(dir.join("worker.log"))?)
            .spawn()?,
    );
    let pid = child.0.id();
    let mut input = child.0.stdin.take().unwrap();
    writeln!(input, "{password}")?;
    let mut lines = BufReader::new(child.0.stdout.take().unwrap()).lines();
    let mut backend = None;
    for probe in &probes {
        let line = lines.next().ok_or("diagnostic worker stopped")??;
        let v: Value = serde_json::from_str(&line)?;
        let evt = &v["denied"];
        assert_eq!(evt["target"], probe.label);
        assert_eq!(evt["sql_sha256"], sha256(probe.sql.as_bytes()));
        assert_eq!(evt["pid"], pid);
        assert_eq!(evt["code"], "42501");
        assert_eq!(evt["role"], "verbal_worker");
        assert_eq!(evt["auth"], "scram-sha-256:verbal_worker");
        assert_eq!(
            evt["backend"],
            *backend.get_or_insert_with(|| evt["backend"].clone())
        );
        evidence(dir, &v)?;
        unchanged(&mut db, dir, probe.label)?;
        writeln!(input, "{}", probe.label)?;
    }
    drop(input);
    let line = lines.next().ok_or("failed before bind")??;
    let addr = line.strip_prefix("listening ").ok_or("no listener")?;
    let guest = fixture.submit(addr, "guest")?;
    assert_eq!(guest.status.code(), Some(1));
    assert!(String::from_utf8(guest.stderr)?.contains("coordinator role"));
    evidence(dir, &json!({"guest":"denied","code":1,"pid":pid}))?;
    unchanged(&mut db, dir, "guest")?;
    assert_eq!(fs::read_dir(dir.join("blobs"))?.count(), 0);
    let start = Instant::now();
    let result = fixture.submit(addr, "coordinator")?;
    let elapsed = start.elapsed();
    let ms = elapsed.as_millis();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(elapsed <= std::time::Duration::from_millis(8000));
    let proposal: Value = serde_json::from_slice(&result.stdout)?;
    save(&dir.join("proposal.json"), &proposal)?;
    assert_eq!(proposal["disposition"], "received_for_review");
    let candidate = &proposal["utterance"];
    assert_eq!(candidate["based_on"], *source);
    assert_eq!(candidate["task_id"], task["task_id"]);
    for name in ["identity", "attempt_id", "model_artifact_id", "read_set"] {
        assert_eq!(candidate[name], material["control"][name]);
    }
    assert_eq!(fs::read_dir(dir.join("blobs"))?.count(), 1);
    assert_eq!(fs::read_dir(dir.join("inputs"))?.count(), 4);
    for name in ["task", "control", "view", "intent"] {
        let bytes = fs::read(dir.join(format!("inputs/{name}.json")))?;
        assert!(bytes == serde_json::to_vec(&material[name])?);
        evidence(
            dir,
            &json!({"input":name,"sha256":sha256(&bytes),"size":bytes.len()}),
        )?;
    }
    for field in [
        "direct_dispatch_allowed",
        "new_external_evidence_credit",
        "direct_state_write_authority",
    ] {
        assert_eq!(candidate[field], false);
    }
    let digest = proposal["output_ref"]["digest"]
        .as_str()
        .ok_or("missing blob")?;
    let path = worker_rpc::artifact_path(&dir.join("blobs"), digest)?;
    assert_eq!(digest, sha256(&fs::read(&path)?));
    assert!(read(&path)? == *candidate && child.0.try_wait()?.is_none());
    evidence(
        dir,
        &json!({"pid":pid,"elapsed_ms":ms,"candidate":digest,"exit":0}),
    )?;
    unchanged(&mut db, dir, "candidate")?;
    drop(child);
    Ok(())
}
