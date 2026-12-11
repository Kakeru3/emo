BEGIN;
-- Prevent one credential from combining roles/lives or carrying private source privileges.
LOCK TABLE emo_episode.lives IN SHARE ROW EXCLUSIVE MODE;
CREATE TEMP TABLE episode_enrollment(login name PRIMARY KEY) ON COMMIT DROP;
INSERT INTO episode_enrollment VALUES (:'actor'),(:'publisher'),(:'speaker'),(:'receiver');
DO $$ DECLARE r pg_roles; BEGIN
 FOR r IN SELECT p.* FROM pg_roles p JOIN episode_enrollment e ON e.login=p.rolname LOOP
   IF NOT r.rolcanlogin OR r.rolsuper OR r.rolbypassrls OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication
    OR EXISTS(SELECT FROM pg_auth_members m WHERE m.member=r.oid)
    OR EXISTS(SELECT FROM emo_episode.lives WHERE r.rolname IN(actor,publisher,speaker,receiver))
    OR EXISTS(SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE
       n.nspname IN('emo_store','emo_reference_world','emo_reflection','emo_annotation','emo_episode')
       AND c.relkind IN('r','v','p') AND has_table_privilege(r.oid,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER'))
    OR EXISTS(SELECT FROM pg_namespace n WHERE n.nspname IN('emo_store','emo_reference_world','emo_reflection','emo_annotation','emo_episode') AND has_schema_privilege(r.oid,n.oid,'CREATE'))
   THEN RAISE EXCEPTION 'role already has incompatible authority: %',r.rolname; END IF;
 END LOOP;
 IF (SELECT count(*) FROM pg_roles p JOIN episode_enrollment e ON e.login=p.rolname) <> 4 THEN RAISE EXCEPTION 'unknown role'; END IF;
END $$;
INSERT INTO emo_episode.lives(agent,branch,run,actor,publisher,speaker,receiver)
VALUES(:'agent',:'branch',:'run',:'actor',:'publisher',:'speaker',:'receiver');
GRANT USAGE ON SCHEMA emo_episode TO :"actor",:"publisher",:"speaker",:"receiver";
GRANT SELECT ON emo_episode.my_scope,emo_episode.my_records,emo_episode.my_views,emo_episode.my_reports TO :"actor",:"publisher";
GRANT SELECT ON emo_episode.receiver_queue TO :"receiver";
GRANT EXECUTE ON FUNCTION emo_episode.accept(text) TO :"receiver";
GRANT EXECUTE ON FUNCTION emo_episode.speak(text,text) TO :"speaker";
GRANT EXECUTE ON FUNCTION emo_episode.offer(text,bigint,bytea,text) TO :"publisher";
GRANT EXECUTE ON FUNCTION emo_episode.recall(text,text,bigint,bigint) TO :"actor";
COMMIT;
