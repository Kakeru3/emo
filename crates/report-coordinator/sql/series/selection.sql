-- The PG connection is dedicated to one exact revision. This owner-only
-- temporary relation is merely a selector, never proof of eligibility.
CREATE FUNCTION emo_delivery.select_revision(v bigint, preparing boolean)
RETURNS TABLE(directory text,ca text,coordinator text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE e emo_delivery.enrollment;
BEGIN
 PERFORM emo_delivery.require_session();
 SELECT q.* INTO e FROM emo_delivery.enrollment q JOIN emo_episode.lives l USING(life)
   WHERE l.publisher=session_user AND q.revision=v;
 IF NOT FOUND THEN RAISE EXCEPTION 'series revision not enrolled'; END IF;
 PERFORM emo_delivery.authorize(e);
 CREATE TEMP TABLE series_revision(
   login name NOT NULL, life bigint NOT NULL, revision bigint NOT NULL, preparing boolean NOT NULL
 ) ON COMMIT PRESERVE ROWS;
 REVOKE ALL ON pg_temp.series_revision FROM PUBLIC;
 INSERT INTO pg_temp.series_revision VALUES(session_user,e.life,v,preparing);
 RETURN QUERY SELECT e.directory,e.ca,e.coordinator;
END $$;

CREATE FUNCTION emo_delivery.choice()
RETURNS TABLE(life bigint, revision bigint, preparing boolean)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE chosen emo_delivery.enrollment;
BEGIN
 PERFORM emo_delivery.require_session();
 IF NOT EXISTS(SELECT FROM pg_class c JOIN pg_roles r ON r.oid=c.relowner
       WHERE c.relnamespace=pg_my_temp_schema() AND c.relname='series_revision'
        AND c.relpersistence='t' AND c.relkind='r' AND r.rolname=current_user
        AND NOT has_table_privilege(session_user,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER'))
 THEN RAISE EXCEPTION 'explicit series revision required'; END IF;
 SELECT t.life,t.revision,t.preparing INTO STRICT life,revision,preparing
 FROM pg_temp.series_revision t JOIN emo_episode.lives l ON t.life=l.life
 WHERE t.login=session_user AND l.publisher=session_user;
 IF (SELECT count(*) FROM pg_temp.series_revision)<>1 THEN RAISE EXCEPTION 'ambiguous series revision'; END IF;
 SELECT q.* INTO STRICT chosen FROM emo_delivery.enrollment q
   JOIN pg_temp.series_revision s ON (s.life,s.revision)=(q.life,q.revision);
 PERFORM emo_delivery.authorize(chosen);
 RETURN NEXT;
END $$;

CREATE FUNCTION emo_delivery.selected()
RETURNS emo_delivery.enrollment LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE e emo_delivery.enrollment;
BEGIN
 SELECT q.* INTO STRICT e FROM emo_delivery.enrollment q JOIN emo_delivery.choice() USING(life,revision);
 PERFORM emo_delivery.authorize(e);
 RETURN e;
END $$;

CREATE FUNCTION emo_delivery.lock_life() RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE e emo_delivery.enrollment;
BEGIN
 SELECT q.* INTO STRICT e FROM emo_delivery.enrollment q JOIN emo_delivery.choice() USING(life,revision);
 PERFORM pg_advisory_xact_lock(e.life);
 PERFORM 1 FROM emo_store.agent_heads h WHERE h.agent_id=e.agent
    AND h.branch_id IN (e.origin,e.derived) ORDER BY h.branch_id FOR UPDATE;
 PERFORM emo_delivery.authorize(e);
 RETURN e.life;
END $$;

CREATE VIEW emo_delivery.my_events WITH(security_barrier=true) AS
 SELECT e.* FROM emo_delivery.events e JOIN emo_delivery.choice() USING(life,revision);
CREATE VIEW emo_delivery.my_archive WITH(security_barrier=true) AS
 SELECT c.id,c.candidate,c.sentence,r.heard,r.recipient::text,c.revision,r.revision AS received_revision
 FROM emo_episode.candidates c JOIN emo_delivery.choice() USING(life,revision)
 LEFT JOIN emo_episode.receptions r USING(life,id);

CREATE FUNCTION emo_delivery.active(e emo_delivery.enrollment)
RETURNS boolean LANGUAGE sql STABLE SET search_path=pg_catalog,pg_temp AS $$
 SELECT EXISTS(SELECT FROM emo_store.agent_heads a,emo_store.agent_heads b WHERE
    (a.agent_id,a.branch_id,a.state_revision,a.writer_epoch)=(e.agent,e.origin,e.revision,e.origin_writer)
    AND (b.agent_id,b.branch_id,b.state_revision,b.writer_epoch)=(e.agent,e.derived,e.revision,e.derived_writer))
$$;

-- Current coordinates and immutable material have different lifetimes. Check
-- the original applied receipt, observed record and both exact frame bytes
-- even after either head advances.
CREATE FUNCTION emo_delivery.source(e emo_delivery.enrollment)
RETURNS text LANGUAGE sql STABLE SET search_path=pg_catalog,pg_temp AS $$
 SELECT jsonb_build_object(
   'profile',to_jsonb(e)||jsonb_build_object('run',l.run,'receiver',l.receiver,'publisher',l.publisher),
   'origin_revision',a.state_revision,'origin_writer',a.writer_epoch,
   'derived_revision',b.state_revision,'derived_writer',b.writer_epoch,
   'sim_ms',convert_from(h.state_bytes,'UTF8')::jsonb->'sim_ms',
   'derived_sim_ms',convert_from(k.state_bytes,'UTF8')::jsonb#>'{source,sim_ms}'
 )::text
 FROM emo_episode.lives l
 JOIN emo_store.agent_heads a ON (a.agent_id,a.branch_id)=(l.agent,l.branch)
 JOIN emo_store.agent_heads b ON (b.agent_id,b.branch_id)=(e.agent,e.derived)
 JOIN emo_store.core_frames h ON (h.agent_id,h.branch_id,h.revision)=(e.agent,e.origin,a.state_revision)
 JOIN emo_store.core_frames k ON (k.agent_id,k.branch_id,k.revision)=(e.agent,e.derived,b.state_revision)
 JOIN emo_store.core_frames s ON (s.agent_id,s.branch_id,s.revision)=(e.agent,e.origin,e.revision)
 JOIN emo_store.core_frames d ON (d.agent_id,d.branch_id,d.revision)=(e.agent,e.derived,e.revision)
 JOIN emo_episode.views v ON (v.life,v.revision)=(e.life,e.revision)
 JOIN emo_episode.records o ON o.life=e.life AND o.id=convert_from(v.data,'UTF8')::jsonb->>'origin'
 JOIN emo_store.input_journal i ON (i.agent_id,i.branch_id,i.record_id)=
   (e.agent,e.origin,convert_from(v.data,'UTF8')::jsonb->>'source_event')
 JOIN emo_store.applied_inputs j ON (j.agent_id,j.branch_id,j.record_id,j.revision)=
   (e.agent,e.origin,i.record_id,e.revision)
 JOIN emo_store.dispatch_receipts r ON (r.agent_id,r.branch_id,r.message_id)=
   (e.agent,e.origin,convert_from(i.payload,'UTF8')::jsonb#>>'{intent,message_id}')
 WHERE (l.life,l.agent,l.branch)=(e.life,e.agent,e.origin)
   AND (s.writer_epoch,d.writer_epoch)=(e.origin_writer,e.derived_writer)
   AND (encode(s.state_digest,'hex'),encode(d.state_digest,'hex'))=(e.origin_sha,e.derived_sha)
   AND o.kind='observed' AND o.origin=e.revision
   AND convert_from(o.entry,'UTF8')::jsonb->>'frame_sha256'=e.origin_sha
   AND convert_from(o.entry,'UTF8')::jsonb#>>'{source,payload,bytes_utf8}'=convert_from(i.payload,'UTF8')
   AND r.evidence=i.payload
   AND convert_from(s.state_bytes,'UTF8')::jsonb @> jsonb_build_object(
       'agent',e.agent,'branch',e.origin,'phase','settled','mode','REFERENCE_ONLY','revision',e.revision,
       'sim_ms',convert_from(v.data,'UTF8')::jsonb->'as_of_ms')
   AND convert_from(d.state_bytes,'UTF8')::jsonb @> jsonb_build_object(
       'profile','OnePass','calibration',null,'format','emo.workspace-reference.v1',
       'source',jsonb_build_object('agent',e.agent,'branch',e.origin,'revision',e.revision,
           'frame_sha256',e.origin_sha,'sim_ms',convert_from(v.data,'UTF8')::jsonb->'as_of_ms'))
   AND jsonb_array_length(convert_from(d.state_bytes,'UTF8')::jsonb->'passes')=1
$$;

CREATE FUNCTION emo_delivery.coordinates() RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE e emo_delivery.enrollment; raw text;
BEGIN
 e:=emo_delivery.selected();
 IF (SELECT preparing FROM emo_delivery.choice()) AND NOT emo_delivery.active(e)
 THEN RAISE EXCEPTION 'series preparation requires current head'; END IF;
 raw:=emo_delivery.source(e);
 IF raw IS NULL THEN RAISE EXCEPTION 'unresolved series source'; END IF;
 RETURN raw;
END $$;
