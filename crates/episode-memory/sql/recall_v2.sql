-- An actor can create an immutable recall from a real bounded scoped read. No raw
-- entries, foreign IDs, observer table, or arbitrary prepared rows are accepted.
BEGIN;
CREATE OR REPLACE FUNCTION emo_episode.recall(k text, key text, rev bigint, cutoff bigint) RETURNS bytea
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE
 l emo_episode.lives;
 admission emo_store.core_frames;
 source emo_store.core_frames;
 result bytea;
 matched jsonb;
 old emo_episode.records;
 ingest_ordinal bigint;
BEGIN
 SELECT * INTO STRICT l FROM emo_episode.lives WHERE actor=session_user;
 PERFORM pg_advisory_xact_lock(l.life);
 SELECT * INTO old FROM emo_episode.records WHERE life=l.life AND id=k;
 IF FOUND THEN
    IF old.kind <> 'recalled' OR old.cue<>key OR old.origin<>rev OR (convert_from(old.entry,'UTF8')::jsonb->>'cutoff')::bigint<>cutoff
     THEN RAISE EXCEPTION 'conflicting recall id'; END IF;
    RETURN old.entry;
 END IF;
 SELECT * INTO STRICT admission FROM emo_store.core_frames WHERE agent_id=l.agent AND branch_id=l.branch ORDER BY revision DESC LIMIT 1;
 IF rev>admission.revision OR rev<1 OR cutoff<0 OR cutoff>coalesce((SELECT max(ord) FROM emo_episode.records WHERE life=l.life),0) THEN RAISE EXCEPTION 'invalid recall window'; END IF;
 SELECT jsonb_agg(hit ORDER BY ord) INTO matched FROM
 (SELECT jsonb_build_object('id',id,'kind',kind,'origin',origin,'digest',encode(digest,'hex'),'facts',convert_from(entry,'UTF8')::jsonb->'facts',
    'claim',convert_from(entry,'UTF8')::jsonb->'claim') hit,ord FROM emo_episode.records
 WHERE life=l.life AND available<=rev AND ord<=cutoff AND cue=key AND kind IN('observed','asserted')
 ORDER BY ord DESC LIMIT 8) q;
 IF matched IS NULL THEN RAISE EXCEPTION 'no eligible scoped cue'; END IF;
 -- These immutable frames can differ even in simulated time after a delayed
 -- recall. The query's ordinal cutoff and its own admission ordinal are independent.
 SELECT * INTO STRICT source FROM emo_store.core_frames
 WHERE (agent_id,branch_id,revision)=(l.agent,l.branch,rev);
 ingest_ordinal:=nextval(pg_get_serial_sequence('emo_episode.records','ord'));
 result:=convert_to(jsonb_build_object(
   'profile','reference.episode.recall.v2','scope',jsonb_build_array(l.agent,l.branch,l.run),
   'id',k,'kind','recalled','cue',key,'cutoff',cutoff,
   'source_revision',source.revision,'source_ms',(convert_from(source.state_bytes,'UTF8')::jsonb->>'sim_ms')::bigint,
   'frame_sha256',encode(source.state_digest,'hex'),
   'available_revision',admission.revision,'available_ms',(convert_from(admission.state_bytes,'UTF8')::jsonb->>'sim_ms')::bigint,
   'available_frame',encode(admission.state_digest,'hex'),'available_ordinal',ingest_ordinal,
   'matched',matched,'producer','episode-memory:recall.v2','facts',NULL,'claim',NULL,'interpretation',NULL)::text,'UTF8');
 INSERT INTO emo_episode.records(life,id,ord,available,origin,kind,cue,entry)
 OVERRIDING SYSTEM VALUE VALUES(l.life,k,ingest_ordinal,admission.revision,source.revision,'recalled',key,result);
 RETURN result;
END $$;
REVOKE ALL ON FUNCTION emo_episode.recall(text,text,bigint,bigint) FROM PUBLIC;
-- Resolve only the two frames already named by an episode. The actor receives
-- clocks, digests and the diagnostic; raw snapshots stay behind the owning view.
CREATE OR REPLACE VIEW emo_episode.recall_lineages WITH(security_barrier=true) AS
 SELECT r.life,r.id,jsonb_build_object(
    'status',CASE
      WHEN fields->>'id' IS DISTINCT FROM r.id OR fields->>'kind' IS DISTINCT FROM 'recalled'
        OR fields->'scope' IS DISTINCT FROM jsonb_build_array(l.agent,l.branch,l.run)
        OR fields->'source_revision' IS DISTINCT FROM to_jsonb(src.revision)
        OR fields->'available_revision' IS DISTINCT FROM to_jsonb(dest.revision)
        OR fields->'source_ms' IS DISTINCT FROM src_clock OR fields->'available_ms' IS DISTINCT FROM dest_clock
        OR sha256(src.state_bytes)<>src.state_digest OR sha256(dest.state_bytes)<>dest.state_digest THEN 'inconsistent'
      WHEN fields->>'profile'='reference.episode.recall.v2' AND fields->>'producer'='episode-memory:recall.v2'
        AND fields->>'frame_sha256'=src_hash AND fields->>'available_frame'=dest_hash
        AND fields->'available_ordinal'=to_jsonb(r.ord) THEN 'verified_two_frames'
      WHEN fields->>'profile'='reference.episode.v1' AND fields->>'producer'='episode-memory:recall.v1'
        AND NOT (fields ? 'available_frame') AND fields->>'frame_sha256'=dest_hash THEN
        CASE WHEN src.revision=dest.revision THEN 'legacy_same_frame' ELSE 'legacy_admission_hash_in_source_field' END
      ELSE 'inconsistent' END,
    'source',jsonb_build_object('revision',src.revision,'sim_ms',src_clock,'frame_sha256',src_hash),
    'admission',jsonb_build_object('revision',dest.revision,'sim_ms',dest_clock,'frame_sha256',dest_hash,'ordinal',r.ord),
    'original_entry_sha256',encode(r.digest,'hex')) AS lineage
 FROM emo_episode.records r JOIN emo_episode.lives l USING(life)
 JOIN emo_store.core_frames src ON (src.agent_id,src.branch_id,src.revision)=(l.agent,l.branch,r.origin)
 JOIN emo_store.core_frames dest ON (dest.agent_id,dest.branch_id,dest.revision)=(l.agent,l.branch,r.available)
 CROSS JOIN LATERAL (SELECT convert_from(r.entry,'UTF8')::jsonb AS fields,
       convert_from(src.state_bytes,'UTF8')::jsonb->'sim_ms' AS src_clock,
       convert_from(dest.state_bytes,'UTF8')::jsonb->'sim_ms' AS dest_clock,
       encode(src.state_digest,'hex') AS src_hash,encode(dest.state_digest,'hex') AS dest_hash) projection
 WHERE r.kind='recalled';
REVOKE ALL ON emo_episode.recall_lineages FROM PUBLIC;
CREATE OR REPLACE VIEW emo_episode.my_records WITH(security_barrier=true) AS
 SELECT r.*,x.lineage AS recall_lineage FROM emo_episode.records r JOIN emo_episode.my_scope USING(life)
 LEFT JOIN emo_episode.recall_lineages x USING(life,id);
SELECT to_regclass('emo_episode.observer_history') IS NOT NULL AS has_episode_observer \gset
\if :has_episode_observer
\ir observer_history.sql
\endif
COMMIT;
