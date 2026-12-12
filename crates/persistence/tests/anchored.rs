use persistence::{Commit, Error, FrameStorage, Message, Scope, Store, digest};
use postgres::{Client, NoTls};
use std::{
    env,
    error::Error as StdError,
    thread,
    time::{Duration, Instant, SystemTime},
};

#[test]
#[ignore = "requires EMO_TEST_ANCHORED_DATABASE_URL pointing to a disposable anchored-v1 PostgreSQL database"]
fn anchored_rows_obey_rollback_digest_scope_reader_and_head_lock() -> Result<(), Box<dyn StdError>>
{
    let url = env::var("EMO_TEST_ANCHORED_DATABASE_URL")?;
    let mut store = Store::connect(&url)?;
    store.init_with_frame_storage(Some(FrameStorage::AnchoredV1))?;
    let agent = format!(
        "frame-test-{}",
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos()
    );
    let scope = Scope {
        agent_id: &agent,
        branch_id: "test",
    };
    let writer = store.acquire(scope)?;
    let mut basis = vec![0xff; 6400];
    basis[3000..4000].fill(0);
    let first = Commit {
        id: "a",
        expected_revision: 0,
        state: &basis,
        digest: digest(&basis),
        inputs: &[],
        messages: &[],
    };
    store.commit(writer, first)?;
    let mut changed = basis.clone();
    changed[105..108].copy_from_slice(b"abc");
    let msgs = [
        Message {
            id: "out",
            payload: b"send",
        },
        Message {
            id: "out",
            payload: b"again",
        },
    ];
    let next = |messages| Commit {
        id: "b",
        expected_revision: 1,
        state: &changed,
        digest: digest(&changed),
        inputs: &[],
        messages,
    };
    assert!(store.commit(writer, next(&msgs)).is_err());
    assert_eq!(store.frame(scope, None)?.unwrap().revision, 1);
    assert!(store.committed_revision(scope, "b")?.is_none());
    let mut controller = Client::connect(&url, NoTls)?;
    let mut tx = controller.transaction()?;
    let pid:i32=tx.query_one("SELECT pg_backend_pid() FROM emo_store.agent_heads WHERE agent_id=$1 AND branch_id=$2 FOR UPDATE",&[&scope.agent_id,&scope.branch_id])?.get(0);
    let mut watcher = Client::connect(&url, NoTls)?;
    let start = Instant::now();
    thread::scope(|threads| -> Result<(), Box<dyn StdError>> {
        let worker = threads.spawn(|| Store::connect(&url)?.commit(writer, next(&msgs[..1])));
        loop {
            let blocked:bool=watcher.query_one("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))",&[&pid])?.get(0);
            if blocked {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "writer never reached locked head"
            );
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(60));
        tx.commit()?;
        assert_eq!(worker.join().unwrap()?, 2);
        Ok(())
    })?;
    println!(
        "verified_head_lock_wait_and_commit_us={}",
        start.elapsed().as_micros()
    );
    let frame = Store::connect(&url)?.frame(scope, Some(2))?.unwrap();
    assert_eq!(frame.state, changed);
    assert_eq!(frame.message_ids, ["out"]);
    let physical=controller.query_one("SELECT anchor_revision,anchor_digest,octet_length(literal_bytes) FROM emo_store.anchor_frames_v1 WHERE agent_id=$1 AND branch_id=$2 AND revision=2",&[&agent,&scope.branch_id])?;
    assert_eq!(physical.get::<_, i64>(0), 1);
    assert_eq!(physical.get::<_, &[u8]>(1), digest(&basis));
    assert!((physical.get::<_, i32>(2) as usize) < changed.len());
    // Change one prerequisite at a time on an attempted new physical record.
    // The profile must reject this at INSERT, before any later reader.
    for columns in [
        "decode(repeat('01',32),'hex'), anchor_digest, starts,lengths",
        "state_digest,decode(repeat('02',32),'hex'),starts,lengths",
        "state_digest,anchor_digest,ARRAY[2147483647],ARRAY[raw_size]",
        "state_digest,anchor_digest,starts,ARRAY[0]",
    ] {
        let sql=format!("INSERT INTO emo_store.anchor_frames_v1(agent_id,branch_id,revision,writer_epoch,commit_id,
             literal_bytes,raw_size,anchor_revision,state_digest,anchor_digest,starts,lengths)
             SELECT agent_id,branch_id,3,writer_epoch,'bad',literal_bytes,raw_size,1,{columns}
             FROM emo_store.anchor_frames_v1 WHERE agent_id=$1 AND branch_id=$2 AND revision=2");
        assert!(
            controller
                .execute(&sql, &[&agent, &scope.branch_id])
                .is_err()
        );
    }
    assert!(store.frame(scope, Some(3))?.is_none());
    assert_eq!(store.claim(writer, "out")?, b"send");
    let new = store.acquire(scope)?;
    assert!(matches!(
        store.commit(writer, next(&[])),
        Err(Error::Fenced)
    ));
    assert!(store.claim(new, "out").is_err());
    store.confirm(new, "out", b"observed in reference")?;
    assert_eq!(
        store.outbox(scope, Some("out"))?[0].evidence.as_deref(),
        Some(b"observed in reference".as_slice())
    );
    assert!(matches!(
        store.init_with_frame_storage(Some(FrameStorage::Raw)),
        Err(Error::FrameProfileMismatch)
    ));
    Ok(())
}
