SELECT f.agent_id,f.branch_id,f.revision,f.writer_epoch,f.commit_id,f.state_bytes,f.state_digest,
 COALESCE((SELECT json_agg(json_build_object(
  'position',a.position,'record_id',i.record_id,'world_id',i.world_id,
  'world_epoch',i.world_epoch,'world_boot_id',i.world_boot_id,'source_id',i.source_id,
  'source_boot_id',i.source_boot_id,'source_seq',i.source_seq,'ingest_seq',i.ingest_seq,
  'received_unix_us',(extract(epoch FROM i.received_at)*1000000)::bigint,
  'payload_length',octet_length(i.payload),'sha256',encode(i.digest,'hex'))
  ORDER BY a.position)::text FROM emo_store.applied_inputs a
  JOIN emo_store.input_journal i USING(agent_id,branch_id,record_id)
  WHERE (a.agent_id,a.branch_id,a.revision)=(f.agent_id,f.branch_id,f.revision)), '[]'),
 COALESCE((SELECT json_agg(json_build_object(
  'message_id',m.message_id,'payload_length',octet_length(m.payload),'sha256',encode(m.digest,'hex'))
  ORDER BY m.message_id COLLATE "C")::text FROM emo_store.outbound_messages m
  WHERE (m.agent_id,m.branch_id,m.revision)=(f.agent_id,f.branch_id,f.revision)), '[]')
 FROM emo_store.core_frames f WHERE f.agent_id=$1 AND f.branch_id=$2
 AND f.revision BETWEEN $3 AND $4 ORDER BY f.revision
