//! Opt-in client timings for the reference clock. The ordinary Store entry
//! points use the same transactions with no recorder and no clock reads.
use crate::{Commit, IngestAck, Result, Source, Store, Writer};
use postgres::Transaction;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Journal,
    Quarantine,
    State,
}

/// One actual call to postgres::Transaction::commit. A transport failure
/// does not establish whether the transaction was durable on the server.
#[derive(Debug, Clone, Copy)]
pub struct CommitWait<'a> {
    pub writer: Writer<'a>,
    pub kind: Kind,
    /// Journal source_seq or the frame's expected_revision, respectively.
    pub sequence: i64,
    pub request: Instant,
    pub response: Instant,
    pub success: bool,
}

pub fn ingest<'a>(
    store: &mut Store,
    writer: Writer<'a>,
    record_id: &str,
    source: Source,
    bytes: &[u8],
    waits: &mut Vec<CommitWait<'a>>,
) -> Result<IngestAck> {
    store.ingest_inner(writer, record_id, source, bytes, Some(waits))
}

pub fn commit<'a>(
    store: &mut Store,
    writer: Writer<'a>,
    commit: Commit,
    waits: &mut Vec<CommitWait<'a>>,
) -> Result<i64> {
    store.commit_inner(writer, commit, Some(waits))
}

pub(super) fn finish<'a>(
    tx: Transaction,
    writer: Writer<'a>,
    kind: Kind,
    sequence: i64,
    waits: Option<&mut Vec<CommitWait<'a>>>,
) -> Result<()> {
    if let Some(waits) = waits {
        let request = Instant::now();
        let result = tx.commit();
        let response = Instant::now();
        waits.push(CommitWait {
            writer,
            kind,
            sequence,
            request,
            response,
            success: result.is_ok(),
        });
        result?;
    } else {
        tx.commit()?;
    }
    Ok(())
}
