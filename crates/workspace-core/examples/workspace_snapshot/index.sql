-- The reference producer has at most one applied input and one message per
-- revision. More than 16 rows (including duplicates from a join) is an error.
-- The producer may check dispatch evidence at read time even on a terminal
-- selection. Bound it here, but only join world evidence for earlier selections.
SELECT h.state_revision AS head, h.writer_epoch AS fence,
       f.revision, f.writer_epoch, f.commit_id, f.state_digest,
       a.record_id, o.message_id,
       octet_length(f.state_bytes) AS state_size,
       octet_length(i.payload) AS input_size,
       octet_length(o.payload) AS outbound_size,
       octet_length(d.evidence) AS dispatch_size,
       octet_length(w.evidence) AS world_size,
       ROW(a.position, i.world_id, i.world_epoch, i.world_boot_id,
           i.source_id, i.source_boot_id, i.source_seq, i.ingest_seq, i.received_at,
           i.digest, o.digest, c.claimed_epoch, c.claimed_at, d.confirmed_epoch,
           d.recorded_at, CASE WHEN octet_length(d.evidence) <= 1048576
               THEN sha256(d.evidence) END, w.sequence, w.digest)::text AS bindings
FROM emo_store.agent_heads h
JOIN emo_store.core_frames f USING(agent_id,branch_id)
LEFT JOIN emo_store.applied_inputs a USING(agent_id,branch_id,revision)
LEFT JOIN emo_store.input_journal i USING(agent_id,branch_id,record_id)
LEFT JOIN emo_store.outbound_messages o USING(agent_id,branch_id,revision)
LEFT JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
LEFT JOIN emo_store.dispatch_receipts d USING(agent_id,branch_id,message_id)
LEFT JOIN emo_reference_world.receipts w
    ON w.agent=o.agent_id AND w.branch=o.branch_id AND w.action_id=o.message_id
    AND f.revision < $3
WHERE f.agent_id=$1 AND f.branch_id=$2 AND f.revision BETWEEN 1 AND $3
ORDER BY f.revision
LIMIT 17
