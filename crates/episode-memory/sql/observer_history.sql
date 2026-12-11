CREATE OR REPLACE VIEW emo_episode.observer_history WITH(security_barrier=true) AS
 SELECT l.agent,l.branch,l.run,r.id,r.ord,r.available,r.kind,r.cue,r.entry,
 encode(r.digest,'hex') AS sha256,
 to_char(r.recorded_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS recorded_at,x.lineage AS recall_lineage
 FROM emo_episode.records r JOIN emo_episode.lives l USING(life)
 LEFT JOIN emo_episode.recall_lineages x ON (x.life,x.id)=(r.life,r.id)
 JOIN emo_reflection.principals p ON (p.agent_id,p.branch_id,p.run_id)=(l.agent,l.branch,l.run)
 WHERE p.login=session_user AND p.capability='observe';
