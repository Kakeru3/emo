//! Researcher custody is separate from the resident's reference inventory.
use super::*;
use std::{collections::BTreeMap, os::unix::fs::MetadataExt};
pub(super) const SESSIONS: [(&str, &str); 7] = [
    ("acquire", A),
    ("supply", B),
    ("eat", A),
    ("receive", B),
    ("transfer", A),
    ("resident_final", A),
    ("partner_final", B),
];
const A_FRAMES: &[&str] = &[
    "study.open",
    "acquire.before",
    "acquire.pickup",
    "eat.before",
    "eat",
    "eat.observation-gap",
    "transfer.before",
    "eat.resynchronized",
    "transfer",
    "transfer.observation-gap",
    "reconnect.absolute",
    "transfer.resynchronized",
];
const B_FRAMES: &[&str] = &[
    "study.open",
    "supply.before",
    "supply",
    "supply.after",
    "receive.before",
    "receive.pickup",
    "reconnect.absolute",
];
pub(super) fn identity(pid: u32) -> Result<Value> {
    let path = PathBuf::from(format!("/proc/{pid}"));
    let stat = fs::read_to_string(path.join("stat"))?;
    let start = stat
        .rsplit_once(')')
        .and_then(|(_, s)| s.split_whitespace().nth(19))
        .ok_or_else(|| eyre!("process start"))?;
    Ok(
        json!({"pid":pid,"start":start,"uid":fs::metadata(&path)?.uid(),
        "host":fs::read_to_string("/etc/machine-id")?.trim(),"boot":fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),
        "namespace":fs::read_link(path.join("ns/pid"))?.to_string_lossy()}),
    )
}
pub(super) fn ledger(branch: &str) -> Result<Value> {
    let mut db = postgres::Client::connect(&url()?, postgres::NoTls)?;
    let mut tx = db
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let mut frames = Vec::new();
    for (actor, expected) in [(A, A_FRAMES), (B, B_FRAMES)] {
        let rows = tx.query(
            "SELECT f.revision,f.commit_id,f.writer_epoch,h.writer_epoch,h.state_revision,
            encode(f.state_digest,'hex'), f.state_digest=sha256(f.state_bytes)
            FROM emo_store.core_frames f JOIN emo_store.agent_heads h USING(agent_id,branch_id)
            WHERE f.agent_id=$1 AND f.branch_id=$2 ORDER BY f.revision",
            &[&actor, &branch],
        )?;
        ensure!(
            rows.len() == expected.len(),
            "unexpected Core frame count for {actor}"
        );
        for (i, (r, name)) in rows.iter().zip(expected).enumerate() {
            let revision = r.get::<_, i64>(0);
            ensure!(
                revision == i as i64 + 1
                    && r.get::<_, String>(1) == *name
                    && r.get::<_, i64>(2) == 1
                    && r.get::<_, i64>(3) == 1
                    && r.get::<_, i64>(4) == rows.len() as i64
                    && r.get::<_, bool>(6),
                "wrong original writer, frame order or digest"
            );
            frames.push(json!({"actor":actor,"id":name,"revision":revision,"epoch":1,"sha256":r.get::<_,String>(5)}));
        }
    }
    let rows=tx.query("SELECT o.agent_id,o.message_id,o.revision,f.writer_epoch,c.claimed_epoch,
        (extract(epoch from c.claimed_at)*1000000)::bigint,a.ticket,a.actuator_pid,a.actuator_host,a.actuator_boot,
        a.pid_namespace,a.actuator_uid,a.process_start,a.closed_by,o.payload,f.state_bytes,
        encode(o.digest,'hex'),o.digest=sha256(o.payload),r.message_id IS NULL,legacy.message_id IS NULL,f.commit_id
        FROM emo_store.outbound_messages o JOIN emo_store.core_frames f USING(agent_id,branch_id,revision)
        JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
        JOIN emo_store.dispatch_admissions a USING(agent_id,branch_id,message_id)
        LEFT JOIN emo_store.dispatch_receipts r USING(agent_id,branch_id,message_id)
        LEFT JOIN emo_store.legacy_dispatch_claims legacy USING(agent_id,branch_id,message_id)
        WHERE o.branch_id=$1 ORDER BY a.ticket",&[&branch])?;
    ensure!(rows.len() == 3, "missing or extra durable food admissions");
    let mut actions = serde_json::Map::new();
    let mut last = 0;
    let mut last_start = 0;
    let mut domain = None;
    for (r, (actor, id, revision)) in
        rows.iter()
            .zip([(B, "supply", 3), (A, "eat", 5), (A, "transfer", 9)])
    {
        let epoch = r.get::<_, i64>(3);
        let claim = r.get::<_, i64>(5);
        ensure!(
            r.get::<_, String>(0) == actor
                && r.get::<_, String>(1) == id
                && r.get::<_, i64>(2) == revision
                && r.get::<_, String>(20) == id
                && epoch == 1
                && r.get::<_, i64>(4) == epoch
                && claim >= last
                && r.get::<_, Option<String>>(13).as_deref() == Some("gateway_boundary")
                && r.get::<_, Vec<u8>>(14) == r.get::<_, Vec<u8>>(15)
                && r.get::<_, bool>(17)
                && r.get::<_, bool>(18)
                && r.get::<_, bool>(19),
            "wrong admitted bytes, writer, claim order or boundary for {id}"
        );
        let identity = (
            r.get::<_, String>(8),
            r.get::<_, String>(9),
            r.get::<_, String>(10),
            r.get::<_, i64>(11),
        );
        let start = r.get::<_, String>(12).parse::<u64>()?;
        ensure!(
            domain.get_or_insert(identity.clone()) == &identity && start >= last_start,
            "admitted process domain or start order"
        );
        last_start = start;
        actions.insert(id.into(),json!({"actor":actor,"branch":branch,"revision":revision,"writer_epoch":epoch,
            "claim_unix_us":claim,"ticket":r.get::<_,i64>(6),"payload_sha256":r.get::<_,String>(16),
            "process":{"pid":r.get::<_,i32>(7),"host":r.get::<_,String>(8),"boot":r.get::<_,String>(9),
                "namespace":r.get::<_,String>(10),"uid":r.get::<_,i64>(11),"start":r.get::<_,String>(12)},"closed_by":"gateway_boundary","receipt":"UNKNOWN"}));
        last = claim;
    }
    tx.commit()?;
    Ok(json!({"frames":frames,"actions":actions}))
}
fn tree(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>) -> Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let path = e.path();
        let kind = e.file_type()?;
        if kind.is_dir() {
            tree(root, &path, files)?;
        } else {
            ensure!(kind.is_file(), "unexpected special file in stopped world");
            files.insert(
                path.strip_prefix(root)?
                    .to_str()
                    .ok_or_else(|| eyre!("path"))?
                    .into(),
                digest(&path)?,
            );
        }
    }
    Ok(())
}
pub(super) fn seal(root: &Path, branch: &str) -> Result<Value> {
    let mut files = BTreeMap::new();
    tree(root, &root.join("server"), &mut files)?;
    for (name, _) in SESSIONS.into_iter().chain([("setup-a", A), ("setup-b", B)]) {
        for ext in ["jsonl", "log", "process.json"] {
            let f = format!("{name}.{ext}");
            files.insert(f.clone(), digest(&root.join(f))?);
        }
    }
    for f in [
        "eat.claim.json",
        "supply.claim.json",
        "transfer.claim.json",
        "server.log",
        "console.log",
        "protocol.md",
        "capture-protocol.md",
        "registration.json",
        "withheld-meal-sample.json",
        "withheld-actor-sample.json",
    ] {
        files.insert(f.into(), digest(&root.join(f))?);
    }
    Ok(
        json!({"profile":"private.g02.archive-seal.v2","branch":branch,"files":files,"database":ledger(branch)?}),
    )
}
pub(super) fn uuid(actor: &str) -> &'static str {
    // UUIDv3("OfflinePlayer:" + exact registered account).
    if actor == A {
        "d68614e8-f80c-3329-a9fa-2583cca54811"
    } else {
        "3e33d363-33e8-3da4-bf86-935a0049ee6d"
    }
}
pub(super) fn read_nbt(path: &Path) -> Result<azalea::protocol::simdnbt::owned::BaseNbt> {
    use azalea::protocol::simdnbt::owned;
    let mut data = vec![];
    flate2::read::GzDecoder::new(File::open(path)?)
        .take(1_048_577)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= 1_048_576, "oversized saved NBT");
    let mut cursor = std::io::Cursor::new(data.as_slice());
    let owned::Nbt::Some(nbt) = owned::read(&mut cursor)? else {
        bail!("empty saved NBT")
    };
    ensure!(
        cursor.position() == data.len() as u64,
        "trailing saved NBT bytes"
    );
    Ok(nbt)
}
pub(super) fn world(root: &Path) -> Result<Value> {
    let cache = load(&root.join("server/data/usercache.json"))?;
    let users = cache.as_array().ok_or_else(|| eyre!("identity cache"))?;
    ensure!(users.len() == 2, "unexpected cached players");
    let mut states = serde_json::Map::new();
    for actor in [A, B] {
        let uid = uuid(actor);
        ensure!(
            users
                .iter()
                .filter(|v| v["name"] == actor && v["uuid"] == uid)
                .count()
                == 1,
            "wrong saved player identity"
        );
        let path = root.join(format!("server/world/players/data/{uid}.dat"));
        let nbt = read_nbt(&path)?;
        let words = nbt.int_array("UUID").ok_or_else(|| eyre!("saved UUID"))?;
        let hex = words.iter().map(|n| format!("{n:08x}")).collect::<String>();
        let inv = nbt
            .list("Inventory")
            .and_then(|l| l.compounds())
            .ok_or_else(|| eyre!("saved inventory"))?;
        ensure!(
            hex == uid.replace('-', "")
                && nbt.float("Health").is_some_and(|h| h.is_finite() && h > 0.)
                && nbt.short("DeathTime") == Some(0)
                && nbt.int("playerGameType") == Some(0)
                && inv.len() == 1
                && inv[0].byte("Slot").is_some_and(|s| (0..9).contains(&s))
                && inv[0].int("count") == Some(1)
                && inv[0]
                    .string("id")
                    .is_some_and(|s| s.to_str() == "minecraft:apple")
                && inv[0]
                    .compound("components")
                    .is_some_and(|c| c.iter().next().is_none()),
            "wrong final ordinary saved state for {actor}"
        );
        states.insert(
            actor.into(),
            json!({"uuid":uid,"health":nbt.float("Health"),"death_timer":0,"gamemode":"survival",
            "hotbar":inv[0].byte("Slot"),"apples":1,"sha256":digest(&path)?}),
        );
    }
    Ok(json!(states))
}
