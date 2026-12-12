//! Copy only frame records from a read-only source into a fresh, disposable measurement DB.
//! The logical-input/outbox transaction proof runs separately on complete reference branches.
use clap::{Parser, ValueEnum};
use persistence::{Commit, FrameStorage, Scope, Store, digest};
use postgres::{Client, IsolationLevel, NoTls};
use sha2::{Digest, Sha256};
use std::{env, error::Error, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Load,
    Verify,
}
#[derive(Parser)]
struct Args {
    #[arg(value_enum)]
    mode: Mode,
    #[arg(value_enum)]
    profile: FrameStorage,
    agent: String,
    branch: String,
    count: i64,
}
fn report(samples: &mut [u128], label: &str) {
    samples.sort_unstable();
    let q = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
    eprintln!(
        "{label},count={},p50_us={},p95_us={},p99_us={},max_us={}",
        samples.len(),
        q(50),
        q(95),
        q(99),
        q(100)
    );
}
fn run() -> Result<()> {
    let a = Args::parse();
    if a.count < 1 {
        return Err("positive count required".into());
    }
    let target_url = env::var("EMO_TEST_DATABASE_URL")?;
    let mut dest = Client::connect(&target_url, NoTls)?;
    let mut src = Client::connect(&env::var("EMO_FRAME_SOURCE_URL")?, NoTls)?;
    let mut source = src
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let readonly: String = source.query_one("SHOW transaction_read_only", &[])?.get(0);
    if readonly != "on" {
        return Err("read-only source required".into());
    }
    let mut store = Store::connect(&target_url)?;
    if matches!(a.mode, Mode::Load) {
        let fresh: bool = dest
            .query_one("SELECT to_regnamespace('emo_store') IS NULL", &[])?
            .get(0);
        if !fresh {
            return Err("load requires a fresh disposable database".into());
        }
        store.init_with_frame_storage(Some(a.profile))?;
    } else {
        // The verification path never acquires a writer or initializes a schema.
        dest.batch_execute("SET default_transaction_read_only=on")?;
        let anchored: bool = dest.query_one(
            "SELECT relkind='v' FROM pg_catalog.pg_class WHERE oid='emo_store.core_frames'::regclass",
            &[],
        )?.get(0);
        if anchored != (a.profile == FrameStorage::AnchoredV1) {
            return Err("verification database has a different frame profile".into());
        }
    }
    let scope = Scope {
        agent_id: &a.agent,
        branch_id: &a.branch,
    };
    let mut writer = None;
    let mut manifest = Sha256::new();
    let mut micros = Vec::new();
    let mut total = 0usize;
    for rev in 1..=a.count {
        let row = source.query_one(
            "SELECT writer_epoch,commit_id,state_bytes,state_digest FROM emo_store.core_frames
            WHERE agent_id=$1 AND branch_id=$2 AND revision=$3",
            &[&a.agent, &a.branch, &rev],
        )?;
        let epoch: i64 = row.get(0);
        let id: &str = row.get(1);
        let state: &[u8] = row.get(2);
        let hash = digest(state);
        if hash != row.get::<_, &[u8]>(3) {
            return Err("source digest mismatch".into());
        }
        total += state.len();
        manifest.update(rev.to_le_bytes());
        manifest.update(hash);
        match a.mode {
            Mode::Load => {
                while writer.is_none_or(|w: persistence::Writer| w.epoch < epoch) {
                    writer = Some(store.acquire(scope)?);
                }
                let w = writer.ok_or("missing writer")?;
                if w.epoch != epoch {
                    return Err("nonmonotonic source writer epoch".into());
                }
                let start = Instant::now();
                let saved = store.commit(
                    w,
                    Commit {
                        id,
                        expected_revision: rev - 1,
                        state,
                        digest: hash,
                        inputs: &[],
                        messages: &[],
                    },
                )?;
                if saved != rev {
                    return Err("unexpected committed revision".into());
                }
                micros.push(start.elapsed().as_micros());
            }
            Mode::Verify => {
                let start = Instant::now();
                let r = dest.query_one(
                    "SELECT writer_epoch,commit_id,state_bytes,state_digest,sha256(state_bytes)
                    FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2 AND revision=$3",
                    &[&a.agent, &a.branch, &rev],
                )?;
                if r.get::<_, i64>(0) != epoch
                    || r.get::<_, &str>(1) != id
                    || r.get::<_, &[u8]>(2) != state
                    || r.get::<_, &[u8]>(3) != hash
                    || r.get::<_, &[u8]>(4) != hash
                {
                    return Err(format!("SQL bytes/identity mismatch at revision {rev}").into());
                }
                micros.push(start.elapsed().as_micros());
            }
        }
        println!("{rev},{epoch},{id},{},{}", state.len(), hex::encode(hash));
    }
    source.commit()?;
    report(
        &mut micros,
        match a.mode {
            Mode::Load => "commit",
            Mode::Verify => "public_sql",
        },
    );
    eprintln!(
        "raw_bytes={total},revision_digest_manifest={}",
        hex::encode(manifest.finalize())
    );
    if matches!(a.mode, Mode::Verify) {
        // Deterministically sample across the entire prefix; begin every read on a fresh client.
        let mut random = Vec::new();
        let mut open = Vec::new();
        let mut x = 20261212u64;
        for i in 0..64 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let r = if i == 0 {
                a.count
            } else {
                1 + (x % a.count as u64) as i64
            };
            let start = Instant::now();
            let mut fresh = Store::connect(&target_url)?;
            open.push(start.elapsed().as_micros());
            let start = Instant::now();
            let frame = fresh
                .frame(scope, Some(r))?
                .ok_or("missing random revision")?;
            if frame.revision != r || digest(&frame.state) != frame.digest {
                return Err("random revision mismatch".into());
            }
            random.push(start.elapsed().as_micros());
        }
        report(&mut open, "fresh_connection");
        report(&mut random, "fresh_connection_frame");
    }
    Ok(())
}
fn main() -> Result<()> {
    run()
}
