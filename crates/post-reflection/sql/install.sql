BEGIN;
CREATE SCHEMA emo_reflection;
REVOKE ALL ON SCHEMA emo_reflection FROM PUBLIC;
CREATE TABLE emo_reflection.principals(
 login name PRIMARY KEY, agent_id text NOT NULL, branch_id text NOT NULL, run_id text NOT NULL,
 capability text NOT NULL CHECK(capability IN ('produce','observe')));
CREATE TABLE emo_reflection.jobs(
 job text PRIMARY KEY CHECK(job ~ '^[0-9a-f]{64}$'),
 agent_id text NOT NULL,branch_id text NOT NULL,run_id text NOT NULL CHECK(emo_store.valid_id(run_id)),
 revision bigint NOT NULL,review_revision bigint NOT NULL CHECK(review_revision>revision),review_ms bigint NOT NULL,
 derived_branch text NOT NULL, record_id text NOT NULL,message_id text NOT NULL,
 evidence bytea NOT NULL, view_bytes bytea NOT NULL,expected_digest text NOT NULL CHECK(expected_digest ~ '^sha256:[0-9a-f]{64}$'),
 UNIQUE(agent_id,branch_id,run_id,revision,review_revision),
 FOREIGN KEY(agent_id,branch_id,record_id) REFERENCES emo_store.input_journal,
 FOREIGN KEY(agent_id,branch_id,message_id) REFERENCES emo_store.dispatch_receipts);
-- The logical frame reader is a view in the anchored profile. All three
-- references still point to a durable frame of the same resident and branch.
DO $frame_keys$
DECLARE frame_table text;
BEGIN
 SELECT CASE relkind WHEN 'r' THEN 'emo_store.core_frames'
                     WHEN 'v' THEN 'emo_store.anchor_frames_v1' END
 INTO STRICT frame_table FROM pg_catalog.pg_class WHERE oid='emo_store.core_frames'::regclass;
 EXECUTE format('ALTER TABLE emo_reflection.jobs
   ADD FOREIGN KEY(agent_id,branch_id,revision) REFERENCES %1$s,
   ADD FOREIGN KEY(agent_id,branch_id,review_revision) REFERENCES %1$s,
   ADD FOREIGN KEY(agent_id,derived_branch,revision) REFERENCES %1$s', frame_table);
END $frame_keys$;
CREATE TABLE emo_reflection.curators(
 login name PRIMARY KEY,agent_id text NOT NULL CHECK(emo_store.valid_id(agent_id)),
 branch_id text NOT NULL CHECK(emo_store.valid_id(branch_id)),run_id text NOT NULL CHECK(emo_store.valid_id(run_id)));
CREATE VIEW emo_reflection.my_curator_scope WITH(security_barrier=true) AS
 SELECT agent_id,branch_id,run_id FROM emo_reflection.curators WHERE login=session_user;
ALTER TABLE emo_reflection.jobs ENABLE ROW LEVEL SECURITY;
CREATE POLICY enrolled_jobs ON emo_reflection.jobs USING
 ((agent_id,branch_id,run_id) IN (SELECT agent_id,branch_id,run_id FROM emo_reflection.my_curator_scope))
 WITH CHECK ((agent_id,branch_id,run_id) IN (SELECT agent_id,branch_id,run_id FROM emo_reflection.my_curator_scope));
CREATE TABLE emo_reflection.outputs(
 job text PRIMARY KEY REFERENCES emo_reflection.jobs, output_bytes bytea NOT NULL,
 produced_by name NOT NULL DEFAULT session_user,recorded_at timestamptz NOT NULL DEFAULT clock_timestamp());
CREATE TRIGGER immutable_jobs BEFORE UPDATE OR DELETE ON emo_reflection.jobs
 FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();
CREATE TRIGGER immutable_outputs BEFORE UPDATE OR DELETE ON emo_reflection.outputs
 FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();
CREATE VIEW emo_reflection.work WITH(security_barrier=true) AS
 SELECT j.job,j.run_id,j.review_ms,j.view_bytes FROM emo_reflection.jobs j
 JOIN emo_reflection.principals p USING(agent_id,branch_id,run_id)
 WHERE p.login=session_user AND p.capability='produce';
CREATE VIEW emo_reflection.history WITH(security_barrier=true) AS
 SELECT j.job,j.agent_id,j.branch_id,j.run_id,j.revision,j.review_revision,j.review_ms,j.derived_branch,j.record_id,j.message_id,
 j.evidence,j.view_bytes,o.output_bytes,o.produced_by,to_char(o.recorded_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS recorded_at
 FROM emo_reflection.jobs j JOIN emo_reflection.outputs o USING(job)
 JOIN emo_reflection.principals p USING(agent_id,branch_id,run_id) WHERE p.login=session_user AND p.capability='observe';
CREATE FUNCTION emo_reflection.append(k text, data bytea) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE expected text; inserted integer;
BEGIN
 SELECT j.expected_digest INTO STRICT expected FROM emo_reflection.jobs j
 JOIN emo_reflection.principals p USING(agent_id,branch_id,run_id)
 WHERE j.job=k AND p.login=session_user AND p.capability='produce';
 IF data IS NULL OR 'sha256:'||encode(sha256(data),'hex') <> expected THEN
   RAISE EXCEPTION 'output does not match the source-bound validated producer';
 END IF;
 INSERT INTO emo_reflection.outputs(job,output_bytes) VALUES(k,data) ON CONFLICT(job) DO NOTHING;
 GET DIAGNOSTICS inserted=ROW_COUNT;
 IF NOT EXISTS(SELECT FROM emo_reflection.outputs WHERE job=k AND output_bytes=data) THEN
   RAISE EXCEPTION 'conflicting existing reflection';
 END IF;
 RETURN inserted=1;
END $$;
REVOKE ALL ON ALL TABLES IN SCHEMA emo_reflection FROM PUBLIC;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA emo_reflection FROM PUBLIC;
COMMIT;
