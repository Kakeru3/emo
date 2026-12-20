-- Owner once per version after the worker binding. CA and coordinator are
-- SHA-256 digests of the public PEM bytes, not keys or DER fingerprints.
\set ON_ERROR_STOP on
BEGIN ISOLATION LEVEL READ COMMITTED;
SET LOCAL search_path=pg_catalog,pg_temp;
SET LOCAL lock_timeout='5s';
SET LOCAL statement_timeout='10s';
SET LOCAL synchronous_commit=on;
SELECT pg_advisory_xact_lock(life) FROM emo_episode.lives WHERE publisher=:'publisher';
SELECT h.branch_id FROM emo_store.agent_heads h JOIN emo_episode.lives l ON h.agent_id=l.agent
 JOIN emo_rpc.bindings w ON w.agent=l.agent WHERE l.publisher=:'publisher'
   AND w.login=:'worker' AND h.branch_id IN (l.branch,w.branch)
 ORDER BY h.branch_id FOR UPDATE OF h;

WITH fresh AS (INSERT INTO emo_delivery.enrollment AS e
 SELECT l.life,v.revision,l.agent,l.branch,w.branch,s.writer_epoch,d.writer_epoch,
        encode(s.state_digest,'hex'),encode(d.state_digest,'hex'),encode(sha256(v.data),'hex'),
        w.login,p.oid,w.leaf,:'ca',:'coordinator',:'directory'
 FROM emo_episode.lives l JOIN emo_episode.views v USING(life)
 JOIN emo_rpc.bindings w ON w.agent=l.agent AND w.branch=convert_from(v.data,'UTF8')::jsonb#>>'{view,source_state,branch_id}'
 JOIN pg_roles p ON p.rolname=w.login
 JOIN emo_store.core_frames s ON (s.agent_id,s.branch_id,s.revision)=(l.agent,l.branch,v.revision)
 JOIN emo_store.core_frames d ON (d.agent_id,d.branch_id,d.revision)=(w.agent,w.branch,v.revision)
 WHERE l.publisher=:'publisher' AND w.login=:'worker' AND v.revision=:'revision'::bigint
   AND NOT EXISTS(SELECT FROM emo_delivery.enrollment old WHERE old.life=l.life
       AND (old.derived<>w.branch OR old.revision>v.revision)) RETURNING e AS selected)

-- Abort if the INSERT missed, an old registration was claimed a second
-- time, either writer changed, or the selected source is no longer current.
SELECT 1/count(*) FROM fresh f WHERE emo_delivery.active(f.selected) AND emo_delivery.source(f.selected) IS NOT NULL;
SELECT emo_delivery.authorize(e) FROM emo_delivery.enrollment e WHERE e.worker=:'worker';
COMMIT;
