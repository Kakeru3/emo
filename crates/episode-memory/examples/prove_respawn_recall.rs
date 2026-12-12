//! Run after building both episode-memory binaries. Never writes the trial or database.
#[path = "prove_respawn_recall/evidence.rs"]
mod evidence;
use emo_contracts::sha256;
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn digest(raw: &[u8]) -> String {
    sha256(raw)[7..].to_owned()
}

struct Reader {
    binary: PathBuf,
    agent: String,
    branch: String,
}

impl Reader {
    fn command(&self, agent: &str, branch: &str, revision: u8, cue: &[&str]) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .env_remove("EMO_RECALL_ORIGINAL")
            .args([
                "--agent",
                agent,
                "--branch",
                branch,
                "--revision",
                &revision.to_string(),
            ])
            .args(cue);
        command
    }

    fn ask(
        &self,
        revision: u8,
        args: &[&str],
        cue: Value,
        answer: Value,
        provenance: &Value,
    ) -> Result<()> {
        let output = self
            .command(&self.agent, &self.branch, revision, args)
            .output()?;
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "recall at {revision}"
        );
        let expected = json!({"version":1,"mode":"REFERENCE_ONLY","kind":"scoped_respawn_recall",
            "provenance":provenance,"cue":cue,"answer":answer});
        assert!(
            serde_json::from_slice::<Value>(&output.stdout)? == expected,
            "answer at {revision}"
        );
        Ok(())
    }

    fn exercise(&self, files: &evidence::Files, rev: u8) -> Result<usize> {
        let read = |path: &str| &files[Path::new(path)];
        let first = read("frame.1.json");
        let input = read("obs.1.json");
        let at = read(&format!("frame.{rev}.json"));
        let source: Value = serde_json::from_slice(first)?;
        let observed: Value = serde_json::from_slice(input)?;
        let reference: Value = serde_json::from_slice(at)?;
        let memory = &source["retained_memory"];
        assert!(
            source["observation_id"] == "obs.1"
                && source["embodiment_epoch"] == 1
                && observed["actor"] == self.agent
                && observed["epoch"] == 1
                && memory["kind"] == "observed_episode"
                && memory["source_session"] == observed["source_session"]
                && memory["packet_seq"] == observed["packet_seq"]
                && memory["position"] == observed["absolute_pos"]
                && memory["own_inventory_before_first_death"] == observed["slots"]
                && reference["retained_memory"] == *memory
                && reference["phase"] == "alive"
                && reference["revision"] == rev
                && reference["embodiment_epoch"] == if rev == 6 { 3 } else { 5 }
        );
        let provenance = json!({"agent":self.agent,"branch":self.branch,"origin":"observed",
            "source_session":observed["source_session"],"packet_seq":observed["packet_seq"],
            "input":{"record_id":"obs.1","sha256":digest(input),"embodiment_epoch":1},
            "original":{"commit_id":"frame.1","sha256":digest(first),"revision":1,"embodiment_epoch":1},
            "reference":{"commit_id":format!("frame.{rev}"),"revision":rev,"sha256":digest(at),
                "embodiment_epoch":reference["embodiment_epoch"]}});
        self.ask(
            rev,
            &["position"],
            json!({"kind":"position"}),
            json!({"status":"found","position":observed["absolute_pos"]}),
            &provenance,
        )?;
        let slots = observed["slots"].as_array().ok_or("empty inventory")?;
        assert_eq!(slots.len(), 46);
        for (index, slot) in slots.iter().enumerate() {
            assert!(slot["slot_id"] == format!("slot.{index}"));
            let status = if slot["quantity"] == 0 {
                "empty"
            } else {
                "found"
            };
            self.ask(
                rev,
                &["slot", &index.to_string()],
                json!({"kind":"slot","index":index}),
                json!({"status":status,"slot":slot}),
                &provenance,
            )?;
        }
        let items: Vec<_> = slots.iter().filter(|s| s["quantity"] != 0).collect();
        assert!(items.len() == 1 && items[0]["quantity"] == 1);
        let item = items[0]["item_ref"].as_str().ok_or("item")?;
        let absent = "minecraft:stone";
        assert_ne!(item, absent);
        self.ask(
            rev,
            &["item", item],
            json!({"kind":"item","item_ref":item}),
            json!({"status":"found","slots":items}),
            &provenance,
        )?;
        self.ask(
            rev,
            &["item", absent],
            json!({"kind":"item","item_ref":absent}),
            json!({"status":"absent","slots":[]}),
            &provenance,
        )?;
        Ok(slots.len() + 3)
    }

    fn refusals(&self) -> Result<usize> {
        let cmd = |args: &[&str]| self.command(&self.agent, &self.branch, 6, args);
        let mut invalid = vec![
            self.command("wrong-agent", &self.branch, 6, &["position"]),
            self.command(&self.agent, "wrong-branch", 6, &["position"]),
            self.command(&self.agent, &self.branch, 5, &["position"]),
            self.command(&self.agent, &self.branch, 13, &["position"]),
            cmd(&["slot", "46"]),
            cmd(&["item", "minecraft:*"]),
            cmd(&["health"]),
            cmd(&["/scheduled_action"]),
            cmd(&["server_rotation"]),
            cmd(&["position", "slot", "0"]),
        ];
        for key in ["EMO_RECALL_INPUTS_SHA", "EMO_RECALL_FRAMES_SHA"] {
            let mut command = cmd(&["position"]);
            command.env(key, "0".repeat(64));
            invalid.push(command);
        }
        let mut offline = cmd(&["position"]);
        // A regular file cannot be a server socket directory. No secondary database.
        let cfg: postgres::Config = env::var("EMO_RECALL_DATABASE_URL")?.parse()?;
        offline.env(
            "EMO_RECALL_DATABASE_URL",
            format!(
                "host='{}' port={} dbname={} options='-c default_transaction_read_only=on'",
                self.binary.display(),
                cfg.get_ports()[0],
                cfg.get_dbname().ok_or("database")?
            ),
        );
        invalid.push(offline);
        for command in &mut invalid {
            let out = command.output()?;
            assert!(
                out.status.code() == Some(1)
                    && out.stdout.is_empty()
                    && out.stderr == b"recall unavailable\n"
            );
        }
        Ok(invalid.len())
    }
}

fn main() -> Result<()> {
    let start = Instant::now();
    let root = PathBuf::from(env::var("EMO_RECALL_ORIGINAL")?);
    let exe = env::current_exe()?;
    let bin = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("example location")?;
    let reader = Reader {
        binary: bin.join("respawn-recall"),
        agent: env::var("EMO_RECALL_AGENT")?,
        branch: env::var("EMO_RECALL_BRANCH")?,
    };
    let files = evidence::original(&root)?;
    let before = evidence::snapshot(&reader.agent, &reader.branch)?;
    evidence::compare(&files, &before, &reader.agent, &reader.branch)?;
    let legacy = Command::new(bin.join("episode-memory"))
        .env_remove("EMO_RECALL_ORIGINAL")
        .arg("--help")
        .output()?;
    assert!(
        legacy.status.success() && std::str::from_utf8(&legacy.stdout)?.contains("episode-memory")
    );
    let first = reader.exercise(&files, 6)?;
    let second = reader.exercise(&files, 12)?;
    let refused = reader.refusals()?;
    assert!(first + second == 98 && refused > 0);
    assert!(before == evidence::snapshot(&reader.agent, &reader.branch)?);
    assert!(files == evidence::original(&root)?);
    println!(
        "{}",
        json!({"mode":"REFERENCE_ONLY","revision_6":first,"revision_12":second,
        "refused":refused,"legacy_help":true,"pg_rows_unchanged":before.values().map(Vec::len).sum::<usize>(),
        "files_unchanged":files.len(),"last_delivery":"UNKNOWN","elapsed_ms":start.elapsed().as_millis()})
    );
    Ok(())
}
