//! Same-host, supervised actuator admission. A lost DB session cannot lift the
//! durable interlock while an already-authorized process may still enqueue.
use super::{Error, Result, Scope, Store, Writer};
use postgres::Transaction;
use std::{fs, io, os::unix::fs::MetadataExt};

fn proc_stat(pid: i32) -> io::Result<(String, String)> {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // comm is parenthesized and can itself contain spaces and parentheses.
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid proc stat");
    let mut fields = raw
        .rsplit_once(')')
        .ok_or_else(invalid)?
        .1
        .split_whitespace();
    let state = fields.next().ok_or_else(invalid)?.to_owned();
    let start = fields.nth(18).ok_or_else(invalid)?.to_owned();
    Ok((state, start))
}
fn environment() -> io::Result<(String, String, String, i64)> {
    Ok((
        fs::read_to_string("/etc/machine-id")?.trim().into(),
        fs::read_to_string("/proc/sys/kernel/random/boot_id")?
            .trim()
            .into(),
        fs::read_link("/proc/self/ns/pid")?
            .to_string_lossy()
            .into_owned(),
        i64::from(fs::metadata("/proc/self")?.uid()),
    ))
}

/// A second session records an irreversible permission before the first
/// session, holding the original branch mutex, can present it to the actuator.
pub struct EnqueueAuthority {
    lock: Store,
    journal: Store,
    pid: i32,
    start: String,
    host: (String, String, String, i64),
}
impl EnqueueAuthority {
    pub fn connect(connection: &str, child_pid: u32) -> Result<Self> {
        let pid = i32::try_from(child_pid).map_err(|_| Error::AdmissionDenied)?;
        let host = environment()?;
        let (_, start) = proc_stat(pid)?;
        if i64::from(fs::metadata(format!("/proc/{pid}"))?.uid()) != host.3 {
            return Err(Error::AdmissionDenied);
        }
        Ok(Self {
            lock: Store::connect(connection)?,
            journal: Store::connect(connection)?,
            pid,
            start,
            host,
        })
    }
    pub fn begin(&mut self, writer: Writer, id: &str, payload: &[u8]) -> Result<EnqueueGuard<'_>> {
        let scope = writer.scope;
        let mut tx = lock_scope(&mut self.lock, scope)?;
        let (host, boot, namespace, uid) = &self.host;
        let ticket=self.journal.0.query_opt(
            "INSERT INTO dispatch_admissions (agent_id,branch_id,message_id,actuator_host,actuator_boot,
                                              pid_namespace,actuator_uid,actuator_pid,process_start)
             SELECT o.agent_id,o.branch_id,o.message_id,$6,$7,$8,$9,$10,$11 FROM outbound_messages o
             JOIN core_frames f USING(agent_id,branch_id,revision)
             JOIN agent_heads h USING(agent_id,branch_id)
             JOIN dispatch_claims c USING(agent_id,branch_id,message_id)
             LEFT JOIN dispatch_receipts r USING(agent_id,branch_id,message_id)
             LEFT JOIN legacy_dispatch_claims legacy USING(agent_id,branch_id,message_id)
             WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3 AND o.payload=$4
               AND h.writer_epoch=$5 AND f.writer_epoch=$5 AND c.claimed_epoch=$5 AND r.message_id IS NULL AND legacy.message_id IS NULL
             ON CONFLICT DO NOTHING RETURNING ticket",
            &[&scope.agent_id,&scope.branch_id,&id,&payload,&writer.epoch,host,boot,namespace,uid,&self.pid,&self.start])?
            .ok_or(Error::AdmissionDenied)?.get(0);
        // Also detects first-session loss during the separate durable insert.
        if tx.query_opt("SELECT 1 FROM agent_heads h WHERE h.agent_id=$1 AND h.branch_id=$2 AND h.writer_epoch=$3
               AND NOT EXISTS(SELECT 1 FROM dispatch_receipts r WHERE r.agent_id=$1 AND r.branch_id=$2 AND r.message_id=$4)",
               &[&scope.agent_id,&scope.branch_id,&writer.epoch,&id])?.is_none() {
            return Err(Error::AdmissionDenied);
        }
        Ok(EnqueueGuard { tx, ticket })
    }
}
fn lock_scope<'a>(store: &'a mut Store, scope: Scope) -> Result<Transaction<'a>> {
    let mut tx = store.0.transaction()?;
    tx.batch_execute("SET LOCAL lock_timeout='1s'")?;
    tx.query_one(
        "SELECT lock_enqueue_scope($1,$2)",
        &[&scope.agent_id, &scope.branch_id],
    )?;
    Ok(tx)
}
pub struct EnqueueGuard<'a> {
    tx: Transaction<'a>,
    ticket: i64,
}
impl EnqueueGuard<'_> {
    /// Call only after ECS enqueue/definite rejection, or confirmed actuator exit.
    pub fn close(mut self) -> Result<()> {
        self.tx.execute("UPDATE dispatch_admissions SET closed_by='gateway_boundary' WHERE ticket=$1 AND closed_by IS NULL",&[&self.ticket])?;
        self.tx.commit()?;
        Ok(())
    }
}
impl Store {
    /// Explicit local recovery. An uncertain action keeps its original delivery
    /// state. This closes only the writer interlock when the actuator is gone.
    pub fn recover_enqueue(&mut self, scope: Scope, id: &str) -> Result<()> {
        let mut tx = lock_scope(self, scope)?;
        let row=tx.query_opt("SELECT actuator_host,actuator_boot,pid_namespace,actuator_uid,actuator_pid,process_start,closed_by
                              FROM dispatch_admissions WHERE agent_id=$1 AND branch_id=$2 AND message_id=$3",
                              &[&scope.agent_id,&scope.branch_id,&id])?.ok_or(Error::AdmissionDenied)?;
        if row.get::<_, Option<String>>(6).is_some() {
            return Ok(());
        }
        let (host, boot, ns, uid) = environment()?;
        if host.is_empty() || host != row.get::<_, String>(0) {
            return Err(Error::AdmissionDenied);
        }
        if boot == row.get::<_, String>(1) {
            if ns != row.get::<_, String>(2) || uid != row.get::<_, i64>(3) {
                return Err(Error::AdmissionDenied);
            }
            match proc_stat(row.get(4)) {
                Ok((state, start))
                    if start == row.get::<_, String>(5) && state != "Z" && state != "X" =>
                {
                    return Err(Error::AdmissionDenied);
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        tx.execute("UPDATE dispatch_admissions SET closed_by='observed_exit' WHERE agent_id=$1 AND branch_id=$2 AND message_id=$3",
            &[&scope.agent_id,&scope.branch_id,&id])?;
        tx.commit()?;
        Ok(())
    }
}
