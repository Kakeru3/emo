-- Run once as owner. Variables publisher, worker and revision.
BEGIN;
LOCK TABLE emo_episode.candidates IN SHARE ROW EXCLUSIVE MODE;
REVOKE EXECUTE ON FUNCTION emo_episode.offer(text,bigint,bytea,text) FROM :"publisher";
INSERT INTO emo_delivery.enrollment
 SELECT l.life,v.revision,l.agent,l.branch,w.branch,s.writer_epoch,d.writer_epoch,
        encode(s.state_digest,'hex'),encode(d.state_digest,'hex'),w.login,w.leaf
 FROM emo_episode.lives l JOIN emo_episode.views v USING(life)
 JOIN emo_rpc.bindings w ON w.agent=l.agent AND w.branch=convert_from(v.data,'UTF8')::jsonb#>>'{view,source_state,branch_id}'
 JOIN emo_store.core_frames s ON (s.agent_id,s.branch_id,s.revision)=(l.agent,l.branch,v.revision)
 JOIN emo_store.core_frames d ON (d.agent_id,d.branch_id,d.revision)=(w.agent,w.branch,v.revision)
 WHERE l.publisher=:'publisher' AND w.login=:'worker' AND v.revision=:'revision'::bigint
   AND w.login NOT IN (l.actor,l.speaker,l.receiver,l.publisher)
   AND NOT EXISTS(SELECT FROM emo_episode.candidates c WHERE c.life=l.life);
-- Abort atomically on missing binding or inherited direct offer privilege.
SELECT 1 / count(*) FROM emo_delivery.enrollment e JOIN emo_episode.lives l USING(life)
 WHERE l.publisher=:'publisher' AND e.worker=:'worker' AND e.revision=:'revision'::bigint
   AND NOT has_function_privilege(l.publisher,'emo_episode.offer(text,bigint,bytea,text)','EXECUTE');
GRANT USAGE ON SCHEMA emo_delivery TO :"publisher";
GRANT SELECT ON emo_delivery.my_events,emo_delivery.my_archive TO :"publisher";
GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA emo_delivery TO :"publisher";
COMMIT;
