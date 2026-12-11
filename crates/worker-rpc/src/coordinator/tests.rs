//! Get a genuine Qwen proposal through the authenticated Execute service, then
//! drive each coordinator control read individually during validation of that receipt.
use super::*;
use std::{
    env,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};
mod pki {
    use crate as worker_rpc;
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/pki.rs"));
}
struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn clock(root: &Path, template: &Value, now: u64) -> Result<()> {
    let mut control = template.clone();
    control["sim_ms"] = json!(now);
    atomic_write(&root.join("control.json"), &serde_json::to_vec(&control)?)
}
async fn execute(
    client: &mut WorkerClient<Channel>,
    envelope: &Envelope,
) -> std::result::Result<Envelope, Status> {
    let mut request = Request::new(envelope.clone());
    request.set_timeout(Duration::from_secs(8));
    Ok(client.execute(request).await?.into_inner())
}
#[tokio::test]
#[ignore = "requires pinned GGUF, llama.cpp and built worker-rpc binary"]
async fn real_cached_execute_and_final_coordinator_read_both_require_monotone_clocks() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let keys = root.join("keys");
    pki::create(&keys)?;
    let coordinator = root.join("review");
    fs::create_dir(&coordinator)?;
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../language-worker/fixtures");
    for name in ["task", "view", "intent", "control"] {
        fs::copy(
            fixtures.join(format!("{name}.json")),
            root.join(format!("{name}.json")),
        )?;
    }
    let template: Value = serde_json::from_slice(&fs::read(root.join("control.json"))?)?;
    let born = 120100;
    clock(root, &template, born)?;
    let bin = env::current_exe()?
        .ancestors()
        .map(|p| p.join("worker-rpc"))
        .find(|p| p.is_file())
        .ok_or("build worker-rpc before real test")?;
    let log = root.join("worker.log");
    let blobs = root.join("blobs");
    let mut worker = Worker(
        Command::new(bin)
            .args(["serve", "--listen", "127.0.0.1:0", "--keys"])
            .arg(keys.join("worker"))
            .arg("--inputs")
            .arg(root)
            .arg("--blobs")
            .arg(&blobs)
            .arg("--llama-completion")
            .arg(env::var("EMO_LLAMA_COMPLETION")?)
            .arg("--model")
            .arg(env::var("EMO_VERBAL_MODEL")?)
            .stdout(Stdio::piped())
            .stderr(fs::File::create(&log)?)
            .spawn()?,
    );
    let mut ready = String::new();
    BufReader::new(worker.0.stdout.take().ok_or("missing startup")?).read_line(&mut ready)?;
    let addr = ready
        .trim()
        .strip_prefix("listening ")
        .ok_or("no listening address")?
        .parse()?;
    let mut client = connect(addr, &keys.join("coordinator"), "coordinator").await?;
    let c = Contracts::new()?;
    let bytes = fs::read(root.join("task.json"))?;
    let task = c.validate_record(TASK, &bytes)?;
    let job = prepare(&c, root, &bytes)?;
    let request = envelope(&c, TASK, bytes)?;
    let result = execute(&mut client, &request).await.map_err(|e| {
        format!(
            "first Execute failed: {e}; worker log {}",
            fs::read_to_string(&log).unwrap_or_default()
        )
    })?;
    let payload = c.verify_envelope(RESULT, &result)?;
    assert_eq!(payload["status"], "proposed");
    assert_eq!(
        safe_integer(&payload["provenance"]["created_sim_time_ms"]),
        Some(born)
    );
    // Same production acceptance code. Each sample is an atomically replaced
    // regular file validated by the normal R4 contract reader, in receipt order.
    for (admitted, first, final_clock, expected) in [
        (120100, 120100, 120100, true),
        (120100, 120150, 120200, true),
        (120100, 120200, 120050, false),
        (120100, 120200, 120150, false),
        (120200, 120150, 120250, false),
    ] {
        let mut timeline = [first, final_clock].into_iter();
        let checked = receive(&c, &task, &job, &result, &blobs, admitted, || {
            clock(
                &coordinator,
                &template,
                timeline.next().ok_or("unexpected control read")?,
            )?;
            validated_control(&c, &coordinator)
        });
        if expected {
            assert_eq!(checked?["disposition"], "received_for_review");
            assert_eq!(timeline.next(), None);
        } else {
            assert!(
                checked
                    .unwrap_err()
                    .to_string()
                    .contains("logical_clock_regression")
            );
        }
    }
    // Query the worker directly, without any local coordinator filter.
    for (now, ok) in [
        (120050, false),
        (120100, true),
        (120200, true),
        (120150, false),
        (120200, true),
    ] {
        clock(root, &template, now)?;
        let actual = execute(&mut client, &request).await;
        eprintln!(
            "cached Execute {now} expected {ok} got {:?}",
            actual.as_ref().map(|r| &r.payload_sha256)
        );
        if ok {
            assert_eq!(actual?.payload_sha256, result.payload_sha256);
        } else {
            let rejected = actual.unwrap_err();
            assert_eq!(rejected.code(), tonic::Code::FailedPrecondition);
            assert!(rejected.message().contains("logical_clock_regression"));
        }
    }
    assert_eq!(
        fs::read_to_string(log)?.matches("execute_started").count(),
        1
    );
    assert_eq!(fs::read_dir(blobs)?.count(), 1);
    println!(
        "real mTLS worker pid {} created at {born}, result {}; five coordinator snapshots and five cached Execute replies checked",
        worker.0.id(),
        result.payload_sha256
    );
    Ok(())
}
