-- Run once, as the deployment owner, in a database with persistence migration 1.
BEGIN;
CREATE SCHEMA emo_annotation;
REVOKE ALL ON SCHEMA emo_annotation FROM PUBLIC;
CREATE TABLE emo_annotation.principals (
    login name PRIMARY KEY,
    author_id text NOT NULL CHECK (emo_store.valid_id(author_id)),
    agent_id text NOT NULL CHECK (emo_store.valid_id(agent_id)),
    branch_id text NOT NULL CHECK (emo_store.valid_id(branch_id)),
    run_id text NOT NULL CHECK (emo_store.valid_id(run_id)),
    may_append boolean NOT NULL
);
-- Storage frames have an (agent, branch, revision) key; run provenance is
-- supplied explicitly once for each selected frame by the experiment curator.
CREATE TABLE emo_annotation.targets (
    agent_id text NOT NULL, branch_id text NOT NULL, revision bigint NOT NULL,
    run_id text NOT NULL CHECK (emo_store.valid_id(run_id)),
    digest text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    registered_by name NOT NULL DEFAULT session_user,
    PRIMARY KEY(agent_id,branch_id,revision),
    UNIQUE(agent_id,branch_id,run_id,revision,digest)
);
-- The anchored profile publishes the same logical bytes through a view.
-- Its durable revision key remains a physical foreign-key target.
DO $$
BEGIN
    IF (SELECT relkind FROM pg_catalog.pg_class WHERE oid='emo_store.core_frames'::regclass)='r' THEN
        ALTER TABLE emo_annotation.targets ADD FOREIGN KEY(agent_id,branch_id,revision) REFERENCES emo_store.core_frames;
    ELSE
        ALTER TABLE emo_annotation.targets ADD FOREIGN KEY(agent_id,branch_id,revision) REFERENCES emo_store.anchor_frames_v1;
    END IF;
END $$;
CREATE FUNCTION emo_annotation.check_target() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE frame bytea; parsed jsonb;
BEGIN
    SELECT state_bytes INTO STRICT frame FROM emo_store.core_frames
      WHERE (agent_id,branch_id,revision)=(NEW.agent_id,NEW.branch_id,NEW.revision);
    IF encode(sha256(frame),'hex') <> NEW.digest THEN
        RAISE EXCEPTION 'target digest mismatch';
    END IF;
    BEGIN
        parsed := convert_from(frame,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN parsed := NULL;
    END;
    IF jsonb_typeof(parsed)='object' AND parsed ? 'identity' AND
       (parsed->'identity') IS DISTINCT FROM jsonb_build_object('agent_id',NEW.agent_id,
           'branch_id',NEW.branch_id,'run_id',NEW.run_id) THEN
        RAISE EXCEPTION 'target contradicts embedded identity';
    END IF;
    NEW.registered_by := session_user;
    RETURN NEW;
END $$;
CREATE TRIGGER check_target BEFORE INSERT ON emo_annotation.targets FOR EACH ROW EXECUTE FUNCTION emo_annotation.check_target();
CREATE TABLE emo_annotation.notes (
    sequence bigint NOT NULL CHECK (emo_store.valid_counter(sequence)),
    agent_id text NOT NULL, branch_id text NOT NULL, run_id text NOT NULL, revision bigint NOT NULL,
    digest text NOT NULL, record_id uuid NOT NULL, author_id text NOT NULL CHECK (emo_store.valid_id(author_id)),
    logged_by name NOT NULL DEFAULT session_user,
    boot uuid NOT NULL, label text NOT NULL CHECK (char_length(label) BETWEEN 1 AND 4096 AND btrim(label)<>''),
    explanation text NOT NULL CHECK (char_length(explanation)<=16384),
    confidence numeric CHECK (confidence BETWEEN 0 AND 1),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    supersedes uuid,
    PRIMARY KEY(agent_id,branch_id,run_id,sequence),
    CHECK (record_id IS DISTINCT FROM supersedes),
    UNIQUE(agent_id,branch_id,run_id,record_id),
    UNIQUE(agent_id,branch_id,run_id,revision,digest,record_id),
    FOREIGN KEY(agent_id,branch_id,run_id,revision,digest) REFERENCES emo_annotation.targets(agent_id,branch_id,run_id,revision,digest),
    FOREIGN KEY(agent_id,branch_id,run_id,revision,digest,supersedes)
        REFERENCES emo_annotation.notes(agent_id,branch_id,run_id,revision,digest,record_id)
);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON emo_annotation.targets FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON emo_annotation.notes FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();

CREATE VIEW emo_annotation.my_targets AS
    SELECT t.*, p.author_id,p.may_append,f.commit_id,substring(f.state_bytes from 1 for 4096) AS preview,octet_length(f.state_bytes) AS size
    FROM emo_annotation.principals p JOIN emo_annotation.targets t USING(agent_id,branch_id,run_id)
    JOIN emo_store.core_frames f USING(agent_id,branch_id,revision)
    WHERE p.login=session_user AND encode(f.state_digest,'hex')=t.digest;

CREATE VIEW emo_annotation.my_notes AS
    SELECT n.revision,n.sequence,n.record_id,jsonb_build_object(
       'schema_version',2,'kind','observer_annotation','record_id',n.record_id,
       'identity',jsonb_build_object('agent_id',n.agent_id,'branch_id',n.branch_id,'run_id',n.run_id),
       'source',jsonb_build_object('source_id','observer.annotation','source_boot_id',n.boot,'source_seq',n.sequence),
       'author_id',n.author_id,'revision_start',n.revision,'revision_end',n.revision,
       'label_text',n.label,'explanation',n.explanation,'confidence',n.confidence,
       'evidence_refs',jsonb_build_array('sha256:'||n.digest,t.commit_id),
       'created_at',to_char(n.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
       'supersedes',n.supersedes,'used_as_training_target_by_default',false) AS payload
    FROM emo_annotation.notes n JOIN emo_annotation.my_targets t USING(agent_id,branch_id,run_id,revision,digest);
-- Security-barrier views protect scoped rows from expressions supplied by SQL readers.
ALTER VIEW emo_annotation.my_targets SET (security_barrier=true);
ALTER VIEW emo_annotation.my_notes SET (security_barrier=true);

CREATE FUNCTION emo_annotation.append(a text,b text,r text,rev bigint,hash text,id uuid,boot_id uuid,
    label_text text,details text,certainty numeric,previous uuid) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE who text; next_sequence bigint; saved emo_annotation.notes%ROWTYPE;
BEGIN
    SELECT author_id INTO STRICT who FROM emo_annotation.my_targets
        WHERE may_append AND (agent_id,branch_id,run_id,revision,digest)=(a,b,r,rev,hash);
    -- Serialize only appends in the same experiment scope. Readers never infer
    -- another branch's activity from hidden gaps in a global counter.
    PERFORM pg_advisory_xact_lock(hashtextextended(jsonb_build_array(a,b,r)::text,174310277));
    SELECT coalesce(max(n.sequence),0)+1 INTO next_sequence FROM emo_annotation.notes n
        WHERE (n.agent_id,n.branch_id,n.run_id)=(a,b,r);
    INSERT INTO emo_annotation.notes(sequence,agent_id,branch_id,run_id,revision,digest,record_id,boot,author_id,label,explanation,confidence,supersedes)
        VALUES(next_sequence,a,b,r,rev,hash,id,boot_id,who,label_text,details,certainty,previous)
        ON CONFLICT(agent_id,branch_id,run_id,record_id) DO NOTHING;
    SELECT * INTO STRICT saved FROM emo_annotation.notes
        WHERE (agent_id,branch_id,run_id,record_id)=(a,b,r,id);
    IF (saved.revision,saved.digest,saved.author_id,saved.logged_by,saved.label,saved.explanation,saved.confidence,saved.supersedes)
       IS DISTINCT FROM (rev,hash,who,session_user,label_text,details,certainty,previous) THEN
        RAISE EXCEPTION 'submission ID already denotes another annotation' USING ERRCODE='23505';
    END IF;
    RETURN (SELECT payload FROM emo_annotation.my_notes WHERE record_id=id);
END $$;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA emo_annotation FROM PUBLIC;
REVOKE ALL ON ALL TABLES IN SCHEMA emo_annotation FROM PUBLIC;
COMMIT;
