BEGIN;
CREATE SCHEMA emo_episode;
REVOKE ALL ON SCHEMA emo_episode FROM PUBLIC;
CREATE TABLE emo_episode.lives(
 life bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, agent text NOT NULL, branch text NOT NULL, run text NOT NULL,
 actor name NOT NULL UNIQUE, publisher name NOT NULL UNIQUE, speaker name NOT NULL UNIQUE, receiver name NOT NULL UNIQUE,
 CHECK(actor<>speaker AND actor<>receiver AND speaker<>receiver AND publisher NOT IN(actor,speaker,receiver)),
 UNIQUE(agent,branch,run), UNIQUE(agent,branch));
CREATE TABLE emo_episode.chat(
 life bigint REFERENCES emo_episode.lives, event_id text CHECK(emo_store.valid_id(event_id)), sender name NOT NULL,
 revision bigint NOT NULL, frame_sha text NOT NULL, sim_ms bigint NOT NULL, heard_at text NOT NULL,
 stream_seq bigint GENERATED ALWAYS AS IDENTITY UNIQUE, utterance text NOT NULL CHECK(length(utterance) BETWEEN 1 AND 8192), PRIMARY KEY(life,event_id));
-- A stream for a synthetic audible public room. The origin is the enrolled server login.
CREATE FUNCTION emo_episode.speak(k text, message text) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE l emo_episode.lives; f emo_store.core_frames; old emo_episode.chat;
BEGIN
 SELECT * INTO STRICT l FROM emo_episode.lives WHERE speaker=session_user;
 PERFORM pg_advisory_xact_lock(l.life);
 SELECT * INTO old FROM emo_episode.chat WHERE life=l.life AND event_id=k;
 IF FOUND THEN
   IF old.utterance IS DISTINCT FROM message THEN RAISE EXCEPTION 'changed public chat ID'; END IF;
   RETURN old.revision;
 END IF;
 SELECT * INTO STRICT f FROM emo_store.core_frames WHERE agent_id=l.agent AND branch_id=l.branch ORDER BY revision DESC LIMIT 1;
 INSERT INTO emo_episode.chat(life,event_id,sender,revision,frame_sha,sim_ms,heard_at,utterance) VALUES(l.life,k,session_user,f.revision,encode(f.state_digest,'hex'),
   (convert_from(f.state_bytes,'UTF8')::jsonb->>'sim_ms')::bigint,
   to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),message);
 RETURN f.revision;
END $$;
CREATE TABLE emo_episode.records(
 life bigint REFERENCES emo_episode.lives, id text NOT NULL CHECK(emo_store.valid_id(id)), ord bigint GENERATED ALWAYS AS IDENTITY,
 available bigint NOT NULL, origin bigint NOT NULL CHECK(origin<=available AND origin>0), kind text NOT NULL
 CHECK(kind IN('observed','asserted','inferred','simulated','recalled','reflected')),
 cue text NOT NULL, recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(), entry bytea NOT NULL, digest bytea GENERATED ALWAYS AS(sha256(entry)) STORED,
 PRIMARY KEY(life,id), UNIQUE(ord));
CREATE TABLE emo_episode.views(
 life bigint REFERENCES emo_episode.lives, revision bigint NOT NULL, data bytea NOT NULL, PRIMARY KEY(life,revision));
CREATE TABLE emo_episode.candidates(
 life bigint REFERENCES emo_episode.lives, id text NOT NULL, revision bigint NOT NULL, candidate bytea NOT NULL, sentence text,
 PRIMARY KEY(life,id), FOREIGN KEY(life,revision) REFERENCES emo_episode.views);
CREATE TABLE emo_episode.receptions(
 life bigint, id text, recipient name NOT NULL DEFAULT session_user, heard text NOT NULL, revision bigint NOT NULL,
 PRIMARY KEY(life,id), FOREIGN KEY(life,id) REFERENCES emo_episode.candidates);
CREATE VIEW emo_episode.my_scope WITH(security_barrier=true) AS SELECT life,agent,branch,run,receiver::text FROM emo_episode.lives WHERE session_user IN(actor,publisher);
CREATE VIEW emo_episode.my_records WITH(security_barrier=true) AS SELECT r.* FROM emo_episode.records r JOIN emo_episode.my_scope USING(life);
CREATE VIEW emo_episode.my_views WITH(security_barrier=true) AS SELECT v.* FROM emo_episode.views v JOIN emo_episode.my_scope USING(life);
CREATE VIEW emo_episode.my_reports WITH(security_barrier=true) AS SELECT c.id,c.candidate,c.sentence,r.heard,r.recipient::text FROM emo_episode.candidates c JOIN emo_episode.my_scope USING(life) LEFT JOIN emo_episode.receptions r USING(life,id);
CREATE FUNCTION emo_episode.accept(k text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE lid bigint; msg text;
BEGIN
 SELECT c.life,c.sentence INTO STRICT lid,msg FROM emo_episode.candidates c JOIN emo_episode.lives l USING(life)
  WHERE l.receiver=session_user AND c.id=k AND c.sentence IS NOT NULL;
 INSERT INTO emo_episode.receptions(life,id,heard,revision) SELECT lid,k,msg,max(f.revision) FROM emo_store.core_frames f JOIN emo_episode.lives l ON (l.agent,l.branch)=(f.agent_id,f.branch_id) WHERE l.life=lid ON CONFLICT DO NOTHING;
 RETURN msg;
END $$;
CREATE VIEW emo_episode.receiver_queue WITH(security_barrier=true) AS
 SELECT c.id,c.sentence FROM emo_episode.candidates c JOIN emo_episode.lives l USING(life)
 WHERE l.receiver=session_user AND c.sentence IS NOT NULL;
-- Only report candidates may be prepared by this login. Receipts and Core state
-- remain unreachable even if the worker writes an invalid utterance.
CREATE FUNCTION emo_episode.offer(k text,rev bigint,material bytea,proposal text) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE l emo_episode.lives; rows integer; v jsonb; m jsonb; w jsonb; intent jsonb; item jsonb; expected text; raw text;
BEGIN
 SELECT * INTO STRICT l FROM emo_episode.lives WHERE publisher=session_user;
 IF rev<>(SELECT max(revision) FROM emo_store.core_frames WHERE agent_id=l.agent AND branch_id=l.branch) THEN RAISE EXCEPTION 'past report authorization'; END IF;
 PERFORM pg_advisory_xact_lock(l.life);
 SELECT convert_from(data,'UTF8')::jsonb INTO STRICT v FROM emo_episode.views WHERE life=l.life AND revision=rev;
 m:=convert_from(material,'UTF8')::jsonb; w:=m->'worker'; intent:=m#>'{actual_material,intent}';
 IF m->>'id' IS DISTINCT FROM k OR m->'source_episode' IS DISTINCT FROM v->'origin'
    OR m#>'{actual_material,view}' IS DISTINCT FROM v->'view'
    OR intent->'source_state' IS DISTINCT FROM v#>'{view,source_state}'
    OR intent->'recipient_refs' IS DISTINCT FROM jsonb_build_array(l.receiver::text)
    OR m->>'selected_span' IS DISTINCT FROM proposal THEN RAISE EXCEPTION 'unbound report offer'; END IF;
 IF proposal IS NOT NULL THEN
    SELECT i INTO STRICT item FROM jsonb_array_elements(v#>'{view,items}') i
      WHERE i->>'feature_id'='own_action_energy_change' AND i->>'epistemic_status'='self_estimate'
       AND i->'memory_evidence_ids'=jsonb_build_array(v->'source_event');
    expected:=CASE item->>'estimate' WHEN '1' THEN 'I estimate that the action changed my energy by plus one.'
      WHEN '-1' THEN 'I estimate that the action changed my energy by minus one.' END;
    raw:=w->>'candidate_utf8_json';
    IF expected IS DISTINCT FROM proposal OR w#>>'{worker_result,status}' IS DISTINCT FROM 'proposed'
      OR w#>>'{worker_result,outputs,0,digest}' IS DISTINCT FROM 'sha256:'||encode(sha256(convert_to(raw,'UTF8')),'hex')
      OR raw::jsonb IS DISTINCT FROM w->'candidate' OR w#>'{candidate,based_on}' IS DISTINCT FROM v#>'{view,source_state}'
      OR intent#>>'{selected_claims,0,content}' IS DISTINCT FROM proposal
      OR w#>>'{candidate,communication_intent_id}' IS DISTINCT FROM intent->>'communication_intent_id'
      OR NOT EXISTS(SELECT FROM jsonb_array_elements(w#>'{candidate,claim_spans}') s
        WHERE s->>'claim_kind'='self_estimate' AND s->'communication_claim_id'=intent#>'{selected_claims,0,claim_id}'
        AND s->'grounded_evidence_event_ids'=jsonb_build_array(v->'source_event') AND (s->>'start')::int>=0
        AND substring(w#>>'{candidate,text}' FROM 1+(s->>'start')::int FOR (s->>'end')::int-(s->>'start')::int)=proposal)
    THEN RAISE EXCEPTION 'proposal is not a grounded, verbatim self estimate'; END IF;
 END IF;
 INSERT INTO emo_episode.candidates VALUES(l.life,k,rev,material,proposal) ON CONFLICT DO NOTHING;
 GET DIAGNOSTICS rows=ROW_COUNT;
 IF NOT EXISTS(SELECT FROM emo_episode.candidates WHERE life=l.life AND id=k AND revision=rev AND candidate=material AND sentence IS NOT DISTINCT FROM proposal)
 THEN RAISE EXCEPTION 'conflicting candidate'; END IF;
 RETURN rows=1;
END $$;
REVOKE ALL ON ALL TABLES IN SCHEMA emo_episode FROM PUBLIC;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA emo_episode FROM PUBLIC;
DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['lives','chat','records','views','candidates','receptions'] LOOP
 EXECUTE format('CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON emo_episode.%I FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact()',t);
 END LOOP;
END $$;
COMMIT;
\ir recall_v2.sql
