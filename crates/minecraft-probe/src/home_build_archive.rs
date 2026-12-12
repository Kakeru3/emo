//! Offline read of a retained normal private construction trial together with its immutable PG chain.
use super::*;
#[path = "home_build_physical.rs"]
mod physical;
use home_build_state::{PEER, PLAN, RES, TARGETS, custody};
use serde_json::{Value, json};
const FILES: &[&str] = &[
    "registration.md",
    "world.json",
    "commands",
    "oracle.jsonl",
    "server.log",
    "setup-HomeResident.jsonl",
    "setup-HomePartner.jsonl",
    "watch.jsonl",
    "partner-left.jsonl",
    "partner-check.jsonl",
    "middle.jsonl",
    "midpoint-read.jsonl",
    "restart-read.jsonl",
    "right.jsonl",
    "complete-read.jsonl",
    "continuation.json",
    "final-stock-HomeResident.jsonl",
    "final-stock-HomePartner.jsonl",
];
const CUSTODY: &[&str] = &[
    "custody-fit.left.json",
    "custody-fit.middle.json",
    "custody-fit.right.json",
];
// These files contain controller observations. The game clients have no access to the ledger.
pub(super) fn check_custody(root: &Path, audit: &Value) -> Result<()> {
    let world: Value = serde_json::from_slice(&fs::read(root.join("world.json"))?)?;
    let current = audit["format"] == "g03.home.read.v4";
    ensure!(
        if current {
            world["dispatch_custody"] == custody::PROFILE
        } else {
            world.get("dispatch_custody").is_none()
        },
        "original admission profile differs"
    );
    if current {
        for who in [RES, PEER] {
            let captures = audit["lives"][who]["dispatch_custody"]
                .as_object()
                .ok_or_else(|| eyre!("missing original admissions"))?;
            for (id, data) in captures {
                let original: Value =
                    serde_json::from_slice(&fs::read(root.join(format!("custody-{id}.json")))?)?;
                custody::sealed(&original, data, &world["server_generation"])?;
                let (successor, source, next_action) = match id.as_str() {
                    "fit.left" => ("middle", Some("origin.fit.middle"), Some("fit.middle")),
                    "fit.middle" if audit["phase"] == "midpoint" => continue, // checked when the child starts
                    "fit.middle" => ("restart-read", Some("restart.read"), Some("fit.right")),
                    "fit.right" => ("final-stock-HomeResident", None, None),
                    _ => return Err(eyre!("unexpected physical action")),
                };
                let stages = lines(root, &format!("{successor}.jsonl"))?;
                let next = &stages
                    .get(1)
                    .ok_or_else(|| eyre!("missing physical successor {successor}"))?["value"];
                if let Some(source) = source {
                    let digest = hash(next)?;
                    ensure!(
                        audit["lives"][RES]["sources"].as_array().is_some_and(|a| a
                            .iter()
                            .any(|r| r["id"] == source && r["digest"] == digest)),
                        "custody successor differs from applied source"
                    );
                }
                let claim = next_action.map(|step| {
                    &audit["lives"][RES]["dispatch_custody"][step]["evidence"]["claim"]
                });
                custody::successor(&original, next, claim)?;
            }
        }
    }
    Ok(())
}
pub(super) fn seal(root: &Path) -> Result<String> {
    let mut files = serde_json::Map::new();
    for f in FILES.iter().chain(CUSTODY) {
        files.insert((*f).into(), json!(digest(&root.join(f))?));
    }
    let receipt = root.join("receipt.json");
    let mut out = File::options()
        .create_new(true)
        .write(true)
        .open(&receipt)?;
    out.write_all(&serde_json::to_vec(&files)?)?;
    out.sync_all()?;
    File::open(root)?.sync_all()?;
    digest(&receipt)
}
fn lines(root: &Path, name: &str) -> Result<Vec<Value>> {
    let raw = fs::read_to_string(root.join(name))?;
    ensure!(raw.ends_with('\n'), "incomplete original stream: {name}");
    raw.lines()
        .map(|line| serde_json::from_str(line).map_err(Into::into))
        .collect()
}
/// Strictly parse the pinned server's printed survival hotbar stack for this fixture.
pub(super) fn server_stock(line: &str, actor: &str) -> Result<u64> {
    let q = line
        .trim_end()
        .strip_prefix(&format!("{actor} has the following entity data: "))
        .ok_or_else(|| eyre!("wrong server inventory owner or record"))?;
    if q == "[]" {
        return Ok(0);
    }
    let stack = q
        .strip_prefix("[{")
        .and_then(|s| s.strip_suffix("}]"))
        .ok_or_else(|| eyre!("invalid server inventory"))?;
    let mut fields = std::collections::BTreeMap::new();
    for field in stack.split(", ") {
        let (k, v) = field
            .split_once(": ")
            .ok_or_else(|| eyre!("malformed inventory component"))?;
        ensure!(
            fields.insert(k, v).is_none(),
            "multiple stacks or duplicate inventory field"
        );
    }
    ensure!(
        fields.len() == 4
            && fields.get("Slot") == Some(&"0b")
            && fields.get("components") == Some(&"{}")
            && fields.get("id") == Some(&"\"minecraft:stone\""),
        "unexpected inventory stack"
    );
    let n = fields
        .get("count")
        .ok_or_else(|| eyre!("missing server stock count"))?
        .parse::<u64>()?;
    ensure!((1..=64).contains(&n), "invalid stack quantity");
    Ok(n)
}
pub(super) fn check(root: &Path, receipt: &str) -> Result<Value> {
    ensure!(
        digest(&root.join("receipt.json"))? == receipt,
        "original receipt mismatch"
    );
    let manifest: Value = serde_json::from_slice(&fs::read(root.join("receipt.json"))?)?;
    let id: Value = serde_json::from_slice(&fs::read(root.join("world.json"))?)?;
    let extra = if id["dispatch_custody"] == custody::PROFILE {
        CUSTODY
    } else {
        &[]
    };
    ensure!(
        manifest
            .as_object()
            .is_some_and(|m| m.len() == FILES.len() + extra.len()),
        "incomplete source manifest"
    );
    for f in FILES.iter().chain(extra) {
        ensure!(
            manifest[*f] == digest(&root.join(f))?,
            "file differs from original: {f}"
        );
    }
    ensure!(
        id["registration"] == PLAN
            && fs::read_to_string(root.join("registration.md"))? == PLAN
            && id["server_generation"]["exe"] == id["server"]
            && id["server"] == "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9"
            && id["server_generation"]["pid"] == id["server_pid"],
        "unregistered world/plan"
    );
    let scope = id["scope"].as_str().ok_or_else(|| eyre!("missing scope"))?;
    let audit = home_build_state::audit(scope, false)?;
    check_custody(root, &audit)?;
    let mut ledger = custody::connect()?;
    for who in [RES, PEER] {
        ensure!(
            audit["lives"][who]["world"] == id["world"],
            "evidence belongs to another world"
        );
        let src = audit["lives"][who]["sources"]
            .as_array()
            .ok_or_else(|| eyre!("missing applied sources"))?;
        for record in src {
            let (file, stage) = match record["id"].as_str() {
                Some("joint.before") => ("watch", "watching"),
                Some("joint.watched") => ("watch", "observed"),
                Some("origin.fit.left") => ("partner-left", "origin"),
                Some("peer.checked") => ("partner-check", "read"),
                Some("origin.fit.middle") => ("middle", "origin"),
                Some("midpoint") => ("midpoint-read", "read"),
                Some("restart.read") => ("restart-read", "read"),
                Some("origin.fit.right") => ("right", "origin"),
                Some("complete") => ("complete-read", "read"),
                _ => return Err(eyre!("unexpected applied construction source")),
            };
            let rows = lines(root, &format!("{file}.jsonl"))?;
            let matching: Vec<_> = rows.iter().filter(|r| r["stage"] == stage).collect();
            ensure!(
                matching.len() == 1,
                "missing/ambiguous ordinary source {file}/{stage}"
            );
            let v = &matching[0]["value"];
            ensure!(
                v["actor"] == who
                    && v["uuid"] == audit["lives"][who]["uuid"]
                    && record["digest"] == hash(v)?,
                "source bytes differ from the applied evidence"
            );
        }
        for action in audit["lives"][who]["actions"].as_array().unwrap() {
            let file = match action.as_str() {
                Some("fit.left") => "partner-left",
                Some("fit.middle") => "middle",
                Some("fit.right") => "right",
                _ => return Err(eyre!("unexpected action")),
            };
            let after = match action.as_str() {
                Some("fit.left") => "middle",
                Some("fit.middle") => "restart-read",
                Some("fit.right") => "final-stock-HomeResident",
                _ => return Err(eyre!("unknown placement")),
            };
            let stages = lines(root, &format!("{after}.jsonl"))?;
            let session = stages
                .iter()
                .find(|r| matches!(r["stage"].as_str(), Some("origin" | "read")))
                .ok_or_else(|| eyre!("missing next ordinary session"))?;
            custody::historical_physical(
                &mut ledger,
                persistence::Scope {
                    agent_id: who,
                    branch_id: scope,
                },
                action.as_str().unwrap(),
                &id["server_generation"],
                &session["value"]["session"],
            )?;
            let rows = lines(root, &format!("{file}.jsonl"))?;
            let outs: Vec<_> = rows.iter().filter(|r| r["stage"] == "enqueued").collect();
            let proposed: Vec<_> = rows.iter().filter(|r| r["stage"] == "intent").collect();
            ensure!(
                outs.len() == 1
                    && proposed.len() == 1
                    && proposed[0]["value"] == outs[0]["value"]["intent"]
                    && outs[0]["value"]["intent"]["id"] == *action
                    && audit["lives"][who]["packet_receipts"][action.as_str().unwrap()]
                        == hash(&outs[0]["value"])?,
                "wrong or non-unique original place packet"
            );
        }
    }
    let original = fs::read_to_string(root.join("server.log"))?;
    ensure!(
        original.matches("Server is now running").count() == 1,
        "different server lifetimes"
    );
    let oracle = lines(root, "oracle.jsonl")?;
    let mut expected = Vec::new();
    for who in [RES, PEER] {
        expected.push(("prepared".to_owned(), format!("data get entity {who} Pos")));
    }
    for (phase, occupied) in [("before", 0), ("midpoint", 2), ("finished", 3)] {
        if phase == "midpoint" {
            expected.push((
                "midpoint-read".into(),
                format!("data get entity {RES} Inventory"),
            ));
        }
        for (i, p) in TARGETS.iter().enumerate() {
            expected.push((phase.into(),format!("execute in minecraft:overworld if block {} {} {} minecraft:{} run time query gametime",p[0],p[1],p[2],if i<occupied{"stone"}else{"air"})));
        }
    }
    for who in [RES, PEER] {
        expected.push((
            format!("final-stock-{who}"),
            format!("data get entity {who} Inventory"),
        ));
    }
    ensure!(
        oracle.len() == expected.len(),
        "missing external oracle results"
    );
    let commands = fs::read_to_string(root.join("commands"))?;
    let actual: Vec<_> = commands.lines().collect();
    let offset = actual
        .len()
        .checked_sub(expected.len())
        .ok_or_else(|| eyre!("incomplete ordinary command log"))?;
    physical::preparation(&actual[..offset])?;
    let mut last = 0;
    let mut ticks = vec![];
    for (i, (row, (phase, cmd))) in oracle.iter().zip(expected).enumerate() {
        ensure!(
            row["stage"] == phase && row["command"] == cmd && actual[offset + i] == cmd,
            "unexpected post-setup world command"
        );
        let index = usize::try_from(
            row["server_log_offset"]
                .as_u64()
                .ok_or_else(|| eyre!("missing oracle position"))?,
        )?;
        let line = row["line"]
            .as_str()
            .ok_or_else(|| eyre!("missing oracle line"))?;
        ensure!(
            line.ends_with('\n')
                && line.lines().count() == 1
                && index >= last
                && original.get(index..).is_some_and(|s| s.starts_with(line)),
            "unbound server truth"
        );
        last = index + line.len();
        if cmd.starts_with("execute") {
            let tick: u64 = line
                .trim_end()
                .strip_prefix("The game time is ")
                .and_then(|v| v.strip_suffix(" tick(s)"))
                .ok_or_else(|| eyre!("unknown block"))?
                .parse()?;
            ensure!(
                ticks.last().is_none_or(|v| tick >= *v),
                "server clock reversed"
            );
            ticks.push(tick);
        }
        if phase == "prepared" {
            let expected = if cmd == format!("data get entity {RES} Pos") {
                format!("{RES} has the following entity data: [8.7d, 200d, 4.8d]")
            } else {
                format!("{PEER} has the following entity data: [6.7d, 200d, 4.8d]")
            };
            ensure!(
                line.trim_end() == expected,
                "wrong original preparation pose"
            );
        }
        if cmd.ends_with("Inventory") {
            let actor = if phase == format!("final-stock-{PEER}") {
                PEER
            } else {
                RES
            };
            ensure!(
                server_stock(line, actor)? == u64::from(phase == "midpoint-read"),
                "unexpected actual stock"
            );
        }
    }
    ensure!(
        ticks.len() == 9 && ticks[3] > ticks[2] && ticks[6] > ticks[5],
        "physical progress did not advance"
    );
    let windows = physical::oracle_windows(&original, &oracle)?;
    physical::sessions(root, &id, &audit, &ticks, &windows)?;
    Ok(
        json!({"archive_sha256":receipt,"scope":scope,"mode":"REFERENCE_ONLY","oracle_rows":oracle.len(),"block_query_ticks":ticks,"stored":audit}),
    )
}
fn hash(v: &Value) -> Result<String> {
    Ok(persistence::digest(&serde_json::to_vec(v)?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_server_stack_and_owner() {
        let line = r#"HomeResident has the following entity data: [{Slot: 0b, components: {}, count: 10, id: "minecraft:stone"}]"#;
        assert_eq!(server_stock(line, RES).unwrap(), 10);
        assert_eq!(server_stock(&line.replace("10", "1"), RES).unwrap(), 1);
        assert!(server_stock(line, PEER).is_err());
        assert!(server_stock(&line.replace("10", "1, count: 0"), RES).is_err());
        assert!(server_stock(&line.replace("10", "0"), RES).is_err());
        assert!(server_stock(&line.replace("0b", "2b"), RES).is_err());
        assert_eq!(
            server_stock("HomePartner has the following entity data: []", PEER).unwrap(),
            0
        );
    }
}
