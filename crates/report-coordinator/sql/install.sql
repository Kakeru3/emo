-- Dedicated, freshly initialized raw reference Store. Run as the trusted owner.
BEGIN;
CREATE SCHEMA emo_delivery;
REVOKE ALL ON SCHEMA emo_delivery FROM PUBLIC;
DO $$ BEGIN
 IF current_setting('server_version_num') <> '170012'
    OR (SELECT relkind FROM pg_class WHERE oid='emo_store.core_frames'::regclass) <> 'r'
    OR EXISTS (SELECT FROM emo_episode.candidates)
 THEN RAISE EXCEPTION 'requires fresh PG17.12 raw database without publications'; END IF;
END $$;

-- The profile permits a single version and attempt per life. In particular,
-- loss of an Execute reply can never free a slot for a different computation.
CREATE TABLE emo_delivery.enrollment(
 life bigint PRIMARY KEY REFERENCES emo_episode.lives,
 revision bigint NOT NULL,
 agent text NOT NULL, origin text NOT NULL, derived text NOT NULL CHECK(derived<>origin),
 origin_writer bigint NOT NULL, derived_writer bigint NOT NULL,
 origin_sha text NOT NULL, derived_sha text NOT NULL,
 worker name NOT NULL UNIQUE REFERENCES emo_rpc.bindings(login),
 leaf text NOT NULL UNIQUE,
 FOREIGN KEY(life,revision) REFERENCES emo_episode.views,
 FOREIGN KEY(agent,origin,revision) REFERENCES emo_store.core_frames,
 FOREIGN KEY(agent,derived,revision) REFERENCES emo_store.core_frames
);
CREATE TABLE emo_delivery.events(
 life bigint REFERENCES emo_delivery.enrollment,
 seq bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
 committed_by text NOT NULL DEFAULT (pg_current_xact_id()::text),
 stage text CHECK(stage IN ('issue','consume','receive','decide','cancel','cancel_rpc')),
 logged_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 login name NOT NULL DEFAULT session_user,
 body bytea NOT NULL, body_sha bytea GENERATED ALWAYS AS(sha256(body)) STORED,
 payload bytea, payload_sha bytea GENERATED ALWAYS AS(sha256(payload)) STORED,
 blob bytea, blob_sha bytea GENERATED ALWAYS AS(sha256(blob)) STORED,
 report text NOT NULL, task text NOT NULL, attempt text NOT NULL, cancel_id text UNIQUE,
 CHECK((cancel_id IS NOT NULL) = (stage='cancel')),
 CHECK(stage IN ('issue','receive') OR payload IS NULL),
 CHECK(blob IS NULL OR (stage='receive' AND payload IS NOT NULL)),
 PRIMARY KEY(life,stage),
 UNIQUE(life,committed_by)
);
CREATE UNIQUE INDEX one_report ON emo_delivery.events(report) WHERE stage='issue';
CREATE UNIQUE INDEX one_task ON emo_delivery.events(task) WHERE stage='issue';
CREATE UNIQUE INDEX one_attempt ON emo_delivery.events(attempt) WHERE stage='issue';
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON emo_delivery.enrollment
 FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON emo_delivery.events
 FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();

CREATE VIEW emo_delivery.my_events WITH(security_barrier=true) AS
 SELECT e.* FROM emo_delivery.events e JOIN emo_episode.lives l USING(life)
 WHERE l.publisher=session_user;

CREATE VIEW emo_delivery.my_archive WITH(security_barrier=true) AS
 SELECT c.id,c.candidate,c.sentence,r.heard,r.recipient::text,
        c.revision,r.revision AS received_revision
 FROM emo_episode.candidates c JOIN emo_episode.lives l USING(life)
 LEFT JOIN emo_episode.receptions r USING(life,id)
 WHERE l.publisher=session_user;

-- A second statement reads current values after any wait on either lock.
CREATE FUNCTION emo_delivery.lock_life() RETURNS bigint
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE e emo_delivery.enrollment;
BEGIN
 SELECT q.* INTO STRICT e FROM emo_delivery.enrollment q
 JOIN emo_episode.lives l USING(life)
 WHERE l.publisher=session_user AND (l.agent,l.branch)=(q.agent,q.origin)
   AND system_user='scram-sha-256:'||session_user::text
   AND current_setting('transaction_isolation')='read committed'
   AND current_setting('synchronous_commit')='on'
   AND current_setting('fsync')='on' AND current_setting('full_page_writes')='on'
   AND NOT has_function_privilege(session_user,'emo_episode.offer(text,bigint,bytea,text)','EXECUTE');
 PERFORM pg_advisory_xact_lock(e.life);
 PERFORM 1 FROM emo_store.agent_heads h WHERE h.agent_id=e.agent
   AND h.branch_id IN (e.origin,e.derived) ORDER BY h.branch_id FOR UPDATE;
 RETURN e.life;
END $$;

-- Expose coordinates and evidence of binding, never Core state or audit bytes.
CREATE FUNCTION emo_delivery.coordinates() RETURNS text
 LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
 SELECT jsonb_build_object(
   'profile',to_jsonb(e)||jsonb_build_object('run',l.run,'receiver',l.receiver,'publisher',l.publisher),
   'origin_revision',a.state_revision,'origin_writer',a.writer_epoch,
   'derived_revision',b.state_revision,'derived_writer',b.writer_epoch,
   'sim_ms',convert_from(h.state_bytes,'UTF8')::jsonb->'sim_ms',
   'derived_sim_ms',convert_from(k.state_bytes,'UTF8')::jsonb#>'{source,sim_ms}'
 )::text
 FROM emo_delivery.enrollment e
 JOIN emo_episode.lives l USING(life)
 JOIN emo_rpc.bindings w ON (w.login,w.leaf,w.agent,w.branch)=(e.worker,e.leaf,e.agent,e.derived)
 JOIN emo_store.agent_heads a ON (a.agent_id,a.branch_id)=(e.agent,e.origin)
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
 WHERE l.publisher=session_user AND (l.agent,l.branch)=(e.agent,e.origin)
   AND (s.writer_epoch,d.writer_epoch)=(e.origin_writer,e.derived_writer)
   AND (encode(s.state_digest,'hex'),encode(d.state_digest,'hex'))=(e.origin_sha,e.derived_sha)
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

-- Single append capability. The trusted publisher runs the Rust admission
-- policy. Only the same life, committed receipt and decision may accompany an
-- offer. The definer has no user-defined objects in its implicit search path.
CREATE FUNCTION emo_delivery.append_event(
 kind text, data bytea, raw bytea, output_blob bytea, archive bytea, sentence text
) RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE lid bigint; e emo_delivery.enrollment; issuance emo_delivery.events;
 b jsonb; m jsonb; rx emo_delivery.events; doc jsonb;
BEGIN
 lid:=emo_delivery.lock_life();
 SELECT * INTO STRICT e FROM emo_delivery.enrollment WHERE life=lid;
 b:=convert_from(data,'UTF8')::jsonb;
 IF kind='issue' THEN
    IF raw IS NULL OR convert_from(raw,'UTF8')::jsonb IS DISTINCT FROM b#>'{request,material,task}'
       OR b#>>'{request,material,id}' IS DISTINCT FROM b->>'report'
       OR b#>>'{request,material,task,task_id}' IS DISTINCT FROM b->>'task'
       OR b#>>'{request,material,task,attempt_id}' IS DISTINCT FROM b->>'attempt'
    THEN RAISE EXCEPTION 'unbound issuance'; END IF;
 ELSE
    SELECT * INTO STRICT issuance FROM emo_delivery.events WHERE life=lid AND stage='issue';
    IF (issuance.report,issuance.task,issuance.attempt) IS DISTINCT FROM
       (b->>'report',b->>'task',b->>'attempt') THEN RAISE EXCEPTION 'wrong request'; END IF;
 END IF;
 IF kind='consume' AND EXISTS(SELECT FROM emo_delivery.events WHERE life=lid AND stage IN ('cancel','decide'))
 THEN RAISE EXCEPTION 'closed'; END IF;
 IF kind='receive' AND NOT EXISTS(SELECT FROM emo_delivery.events WHERE life=lid AND stage='consume')
 THEN RAISE EXCEPTION 'no delivery right'; END IF;
 IF kind='cancel_rpc' AND NOT EXISTS(SELECT FROM emo_delivery.events WHERE life=lid AND stage='cancel')
 THEN RAISE EXCEPTION 'no cancellation'; END IF;
 -- A cancellation diagnostic is free text, even when it reads 'offered'.
 IF sentence IS NOT NULL OR archive IS NOT NULL OR (kind='decide' AND b->>'reason'='offered') THEN
    IF kind<>'decide' OR sentence IS NULL OR archive IS NULL OR b->>'reason' IS DISTINCT FROM 'offered'
       OR EXISTS(SELECT FROM emo_delivery.events WHERE life=lid AND stage='cancel')
    THEN RAISE EXCEPTION 'invalid offer'; END IF;
    SELECT * INTO STRICT rx FROM emo_delivery.events WHERE life=lid AND stage='receive';
    doc:=convert_from(archive,'UTF8')::jsonb;
    m:=convert_from(issuance.body,'UTF8')::jsonb#>'{request,material}';
    IF rx.blob IS NULL OR convert_from(rx.body,'UTF8')::jsonb->>'reason' IS DISTINCT FROM 'eligible'
       OR doc->'actual_material' IS DISTINCT FROM m
       OR doc#>'{worker,worker_result}' IS DISTINCT FROM convert_from(rx.payload,'UTF8')::jsonb
       OR doc#>>'{worker,candidate_utf8_json}' IS DISTINCT FROM convert_from(rx.blob,'UTF8')
       OR NOT EXISTS(SELECT FROM emo_store.agent_heads a, emo_store.agent_heads d
           WHERE (a.agent_id,a.branch_id,a.state_revision,a.writer_epoch)=(e.agent,e.origin,e.revision,e.origin_writer)
             AND (d.agent_id,d.branch_id,d.state_revision,d.writer_epoch)=(e.agent,e.derived,e.revision,e.derived_writer))
    THEN RAISE EXCEPTION 'offer differs from active receipt'; END IF;
    IF NOT emo_episode.offer(issuance.report,e.revision,archive,sentence)
    THEN RAISE EXCEPTION 'unexpected prior offer'; END IF;
 END IF;
 INSERT INTO emo_delivery.events(life,stage,body,payload,blob,report,task,attempt,cancel_id)
 VALUES(lid,kind,data,raw,output_blob,b->>'report',b->>'task',b->>'attempt',b->>'cancel_id');
END $$;
REVOKE ALL ON ALL TABLES IN SCHEMA emo_delivery FROM PUBLIC;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA emo_delivery FROM PUBLIC;
COMMIT;
