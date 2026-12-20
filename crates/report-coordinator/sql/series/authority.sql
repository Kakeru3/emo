-- Called as the trusted installer by definer functions. Compare effective
-- grants on every use, even for a connection opened before an ACL change.
CREATE FUNCTION emo_delivery.check_role(u name, bound oid, duty text)
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE spaces name[]; views oid[]; functions oid[];
BEGIN
 spaces:=CASE duty
   WHEN 'publisher' THEN ARRAY['emo_episode','emo_delivery']::name[]
   WHEN 'worker' THEN ARRAY['emo_rpc']::name[]
   ELSE ARRAY['emo_episode']::name[] END;
 views:=CASE duty
   WHEN 'worker' THEN ARRAY['emo_rpc.my_binding'::regclass]::oid[]
   WHEN 'receiver' THEN ARRAY['emo_episode.receiver_queue'::regclass]::oid[]
   WHEN 'speaker' THEN ARRAY[]::oid[]
   ELSE ARRAY['emo_episode.my_scope'::regclass,'emo_episode.my_views'::regclass,
              'emo_episode.my_records'::regclass,'emo_episode.my_reports'::regclass]::oid[] END;
 IF duty='publisher' THEN
   views:=views || ARRAY['emo_delivery.my_events'::regclass,'emo_delivery.my_archive'::regclass]::oid[];
 END IF;
 functions:=CASE duty
    WHEN 'actor' THEN ARRAY['emo_episode.recall(text,text,bigint,bigint)'::regprocedure]::oid[]
    WHEN 'speaker' THEN ARRAY['emo_episode.speak(text,text)'::regprocedure]::oid[]
    WHEN 'receiver' THEN ARRAY['emo_episode.accept(text)'::regprocedure,'emo_episode.inbox()'::regprocedure]::oid[]
    WHEN 'publisher' THEN ARRAY[
      'emo_delivery.select_revision(bigint,boolean)'::regprocedure,
      'emo_delivery.choice()'::regprocedure,
      'emo_delivery.lock_life()'::regprocedure,
      'emo_delivery.coordinates()'::regprocedure,
      'emo_delivery.append_event(text,bytea,bytea,bytea,bytea,text)'::regprocedure,
      'emo_delivery.fingerprint()'::regprocedure,
      'emo_delivery.disposition(text,text,boolean)'::regprocedure]::oid[]
    ELSE ARRAY[]::oid[] END;

 IF NOT EXISTS(SELECT FROM pg_roles p WHERE p.oid=bound AND p.rolname=u
        AND p.rolcanlogin AND NOT(p.rolsuper OR p.rolcreatedb OR p.rolcreaterole OR
            p.rolreplication OR p.rolbypassrls OR p.rolinherit))
     OR EXISTS(SELECT FROM pg_auth_members m WHERE m.member=bound OR m.roleid=bound)
     OR EXISTS(SELECT FROM pg_database d WHERE d.datdba=bound)
     OR has_database_privilege(bound,current_database(),'CREATE,TEMPORARY')
     OR NOT has_database_privilege(bound,current_database(),'CONNECT')
     OR EXISTS(SELECT FROM pg_namespace n
        WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
         AND (n.nspowner=bound OR has_schema_privilege(bound,n.oid,'CREATE,USAGE WITH GRANT OPTION')
           OR (n.nspname<>'public' AND has_schema_privilege(bound,n.oid,'USAGE')<>(n.nspname=ANY(spaces)))))
     OR EXISTS(SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
         AND (c.relowner=bound OR
           (c.relkind IN ('r','v','m','p','f') AND (
            has_table_privilege(bound,c.oid,'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')
            OR has_any_column_privilege(bound,c.oid,'INSERT,UPDATE,REFERENCES,SELECT WITH GRANT OPTION')
            OR has_any_column_privilege(bound,c.oid,'SELECT')<>(c.oid=ANY(views))
            OR has_table_privilege(bound,c.oid,'SELECT')<>(c.oid=ANY(views))))
           OR (c.relkind='S' AND has_sequence_privilege(bound,c.oid,'USAGE,SELECT,UPDATE'))))
     OR EXISTS(SELECT FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
        WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
         AND (p.proowner=bound OR
            ((p.prosecdef OR n.nspname IN ('emo_delivery','emo_episode','emo_rpc'))
             AND (has_function_privilege(bound,p.oid,'EXECUTE')<>(p.oid=ANY(functions))
                OR has_function_privilege(bound,p.oid,'EXECUTE WITH GRANT OPTION'))))) THEN
    RAISE EXCEPTION 'series role mismatch for %', duty;
 END IF;
END $$;

CREATE FUNCTION emo_delivery.check_life(lid bigint)
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE l emo_episode.lives; p emo_delivery.principals; total int:=0;
BEGIN
 SELECT * INTO STRICT l FROM emo_episode.lives WHERE life=lid;
 FOR p IN SELECT * FROM emo_delivery.principals WHERE life=lid LOOP
   IF p.login::text IS DISTINCT FROM (to_jsonb(l)->>p.duty)
       OR EXISTS(SELECT FROM emo_rpc.bindings w WHERE w.login=p.login)
       OR EXISTS(SELECT FROM emo_episode.lives a WHERE a.life<>lid AND p.login IN(a.actor,a.speaker,a.receiver,a.publisher))
   THEN RAISE EXCEPTION 'series mixed identities'; END IF;
   PERFORM emo_delivery.check_role(p.login,p.role_oid,p.duty);
   total:=total+1;
 END LOOP;
 IF total<>4 THEN RAISE EXCEPTION 'series life not enrolled'; END IF;
END $$;

CREATE FUNCTION emo_delivery.authorize(e emo_delivery.enrollment)
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
BEGIN
 PERFORM emo_delivery.check_life(e.life);
 PERFORM emo_delivery.check_role(e.worker,e.worker_oid,'worker');
 IF NOT EXISTS(SELECT FROM emo_episode.lives l JOIN emo_rpc.bindings w ON w.agent=l.agent
     WHERE l.life=e.life AND (l.agent,l.branch,w.login,w.branch,w.leaf)=(e.agent,e.origin,e.worker,e.derived,e.leaf))
    OR EXISTS(SELECT FROM emo_episode.lives l WHERE e.worker IN(l.actor,l.publisher,l.receiver,l.speaker))
    OR NOT EXISTS(SELECT FROM emo_episode.views v WHERE v.life=e.life AND v.revision=e.revision
        AND encode(sha256(v.data),'hex')=e.view_sha)
 THEN RAISE EXCEPTION 'series registration mismatch'; END IF;
END $$;

CREATE FUNCTION emo_delivery.require_session()
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
BEGIN
 IF system_user IS DISTINCT FROM 'scram-sha-256:'||session_user::text OR inet_server_addr() IS NOT NULL
    OR current_setting('transaction_isolation')<>'read committed'
    OR current_setting('synchronous_commit')<>'on' OR current_setting('fsync')<>'on'
    OR current_setting('full_page_writes')<>'on'
 THEN RAISE EXCEPTION 'series connection profile mismatch'; END IF;
END $$;
