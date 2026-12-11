SELECT n.payload::text FROM emo_annotation.my_notes n
WHERE EXISTS (
    SELECT FROM emo_reflection.history h
    WHERE h.agent_id=n.payload#>>'{identity,agent_id}'
      AND h.branch_id=n.payload#>>'{identity,branch_id}'
      AND h.run_id=n.payload#>>'{identity,run_id}'
      AND h.revision=n.revision
      AND n.payload#>>'{evidence_refs,0}'='sha256:'||(convert_from(h.evidence,'UTF8')::jsonb->>'source_frame_sha256')
) ORDER BY n.sequence
