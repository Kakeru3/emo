//! Read-only checks against independent PG facts, including censored effects.
use super::*;
use persistence::Delivery;
use std::io::Write;

pub fn effect(db: &mut Client, i: &Intent, epoch: i64, confirmed: bool) -> Result<Receipt> {
    let row=db.query_one("SELECT o.payload,o.digest,c.claimed_epoch,r.sequence,r.evidence,d.evidence
        FROM emo_store.outbound_messages o
        JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
        JOIN emo_reference_world.receipts r ON (r.agent,r.branch,r.action_id)=(o.agent_id,o.branch_id,o.message_id)
        LEFT JOIN emo_store.dispatch_receipts d USING(agent_id,branch_id,message_id)
        WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.revision=$3 AND o.message_id=$4",
        &[&i.agent,&i.branch,&i.revision,&i.message_id])?;
    let issued: &[u8] = row.get(0);
    let bytes: &[u8] = row.get(4);
    assert_eq!(issued, serde_json::to_vec(i)?);
    assert_eq!(row.get::<_, &[u8]>(1), digest(issued));
    assert_eq!(row.get::<_, i64>(2), epoch);
    assert_eq!(row.get::<_, Option<&[u8]>>(5), confirmed.then_some(bytes));
    let receipt: Receipt = serde_json::from_slice(bytes)?;
    assert_eq!(bytes, serde_json::to_vec(&receipt)?);
    assert_eq!(&receipt.intent, i);
    assert_eq!(receipt.intent_sha256, sha(issued));
    assert_eq!(receipt.after.sequence, i.observation.sequence + 1);
    assert_eq!(row.get::<_, i64>(3), receipt.after.sequence);
    assert_eq!(
        receipt.after.energy,
        i.observation.energy
            + match i.selected.as_str() {
                "recover" => 1,
                "avoid-loss" => -1,
                _ => return Err("unknown action".into()),
            }
    );
    Ok(receipt)
}

pub fn audit_register(url: &str, s: Scope, after: &Observation) -> Result<()> {
    let mut db = Client::connect(url, NoTls)?;
    let row=db.query_one("SELECT sequence,energy,(SELECT count(*) FROM emo_reference_world.receipts WHERE agent=$1 AND branch=$2)
        FROM emo_reference_world.registers WHERE agent=$1 AND branch=$2",&[&s.agent_id,&s.branch_id])?;
    assert_eq!(
        (
            row.get::<_, i64>(0),
            row.get::<_, i32>(1),
            row.get::<_, i64>(2)
        ),
        (after.sequence, after.energy, after.sequence)
    );
    let mut store = Store::connect(url)?;
    let actions = store.outbox(s, None)?;
    assert_eq!(actions.len(), after.sequence as usize);
    assert!(actions.iter().all(|a| a.delivery == Delivery::Confirmed));
    assert!(store.pending_inputs(s)?.is_empty());
    Ok(())
}

pub fn archive(url: &str, p: &Profile, out: &Path) -> Result<()> {
    let mut store = Store::connect(url)?;
    let mut db = Client::connect(url, NoTls)?;
    let mut log = fs::File::create(out.join("archive.jsonl"))?;
    for source in [&p.setup.replay, &p.setup.heldout] {
        let s = Scope {
            agent_id: &source.agent,
            branch_id: &source.branch,
        };
        assert_eq!(store.frame(s, None)?.unwrap().revision, 43);
        let mut state = Observation {
            sequence: 0,
            energy: 900,
        };
        for rev in (2..=42).step_by(2) {
            let f = store.frame(s, Some(rev))?.unwrap();
            let result = store.frame(s, Some(rev + 1))?.unwrap();
            let bytes = store.input(s, &result.inputs[0])?.unwrap();
            let r: Receipt = serde_json::from_slice(&bytes)?;
            assert_eq!(
                (&r.intent.agent, &r.intent.branch),
                (&source.agent, &source.branch)
            );
            assert_eq!(r.intent.revision, rev);
            assert_eq!(r.intent.observation, state);
            assert_eq!(r, effect(&mut db, &r.intent, f.writer_epoch, true)?);
            assert_eq!(bytes, serde_json::to_vec(&r)?);
            writeln!(
                log,
                "{}",
                json!({"issued":hex::encode(f.digest),"settled":hex::encode(result.digest),"receipt":r,"sha256":sha(&bytes)})
            )?;
            state = r.after;
        }
        audit_register(url, s, &state)?;
    }
    Ok(())
}

pub fn checkpoint(url: &str, p: &Profile, r: &Resident, out: &Path, reloaded: bool) -> Result<()> {
    let t = r.snapshot().head.now_ms;
    let path = out.join(format!("at-{t}.json"));
    let i = &r.snapshot().latest.as_ref().unwrap().intent;
    let mut store = Store::connect(url)?;
    let f = store.frame(scope(p), Some(i.revision))?.unwrap();
    let mut db = Client::connect(url, NoTls)?;
    let effect = effect(&mut db, i, f.writer_epoch, t != 1300)?;
    if t == 1300 {
        assert!(r.snapshot().open);
        assert_eq!(r.snapshot().head.fresh.len(), 1);
        assert_eq!(
            store.outbox(scope(p), Some(&i.message_id))?[0].delivery,
            Delivery::Unknown
        );
        assert_eq!(effect.after.sequence, 2);
    } else {
        assert_eq!(t, 600_000);
        assert_eq!(
            r.snapshot()
                .core()?
                .ledger()
                .state()
                .confirmed_outcome_count_since_update,
            0
        );
    }
    let proof = serde_json::to_vec(
        &json!({"frame":sha(&r.frame().state),"revision":r.frame().revision,"effect":effect}),
    )?;
    if reloaded {
        assert_eq!(proof, fs::read(path)?);
        fs::write(out.join(format!("reloaded-{t}.json")), proof)?;
    } else {
        fs::write(path, proof)?;
    }
    Ok(())
}
