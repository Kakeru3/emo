SELECT encode(i.digest,'hex'), encode(o.digest,'hex'), encode(sha256(r.evidence),'hex'),
       encode(w.state_digest,'hex'), i.payload=r.evidence
FROM emo_store.input_journal i
JOIN emo_store.applied_inputs a USING(agent_id,branch_id,record_id)
JOIN emo_store.outbound_messages o ON
    (o.agent_id,o.branch_id,o.message_id,o.revision)=(i.agent_id,i.branch_id,$5,$4::bigint-1)
JOIN emo_store.dispatch_receipts r ON
    (r.agent_id,r.branch_id,r.message_id)=(o.agent_id,o.branch_id,o.message_id)
JOIN emo_store.core_frames w ON (w.agent_id,w.branch_id,w.revision)=(i.agent_id,$6,a.revision)
WHERE (i.agent_id,i.branch_id,i.record_id,a.revision)=($1,$2,$3,$4)
