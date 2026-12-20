-- Fresh dedicated installation only. Never apply over a live database.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL search_path=pg_catalog,pg_temp;
SET LOCAL synchronous_commit=on;
SET LOCAL lock_timeout='5s';
SET LOCAL statement_timeout='10s';
CREATE SCHEMA emo_delivery;
REVOKE ALL ON SCHEMA emo_delivery FROM PUBLIC;
LOCK TABLE emo_episode.lives,emo_rpc.bindings IN ACCESS EXCLUSIVE MODE;
DO $$ BEGIN
 IF current_setting('server_version_num') <> '170012'
    OR current_setting('fsync') <> 'on' OR current_setting('full_page_writes') <> 'on'
    OR current_setting('listen_addresses') <> '' OR inet_server_addr() IS NOT NULL
    OR (SELECT relkind FROM pg_class WHERE oid='emo_store.core_frames'::regclass) <> 'r'
    OR EXISTS(SELECT FROM emo_episode.lives) OR EXISTS(SELECT FROM emo_rpc.bindings)
    OR EXISTS(SELECT FROM emo_store.agent_heads WHERE state_revision>1)
    OR EXISTS(SELECT FROM emo_store.input_journal)
    OR EXISTS(SELECT FROM pg_database d,
         LATERAL aclexplode(coalesce(d.datacl,acldefault('d',d.datdba))) a
         WHERE datname=current_database() AND a.grantee=0 AND a.privilege_type IN ('CREATE','TEMPORARY'))
 THEN RAISE EXCEPTION 'series requires a fresh dedicated PG17.12 raw Store'; END IF;
END $$;
CREATE UNIQUE INDEX one_delivery_life ON emo_episode.lives(agent);
CREATE UNIQUE INDEX one_candidate_per_version ON emo_episode.candidates(life,revision);

CREATE TABLE emo_delivery.principals(
 life bigint NOT NULL REFERENCES emo_episode.lives,
 duty text NOT NULL CHECK(duty IN ('actor','publisher','speaker','receiver')),
 login name NOT NULL UNIQUE, role_oid oid NOT NULL UNIQUE,
 PRIMARY KEY(life,duty)
);

CREATE TABLE emo_delivery.enrollment(
 life bigint REFERENCES emo_episode.lives,
 revision bigint CHECK(revision BETWEEN 1 AND 9007199254740991),
 agent text NOT NULL, origin text NOT NULL, derived text NOT NULL CHECK(derived<>origin),
 origin_writer bigint NOT NULL, derived_writer bigint NOT NULL,
 origin_sha text NOT NULL, derived_sha text NOT NULL, view_sha text NOT NULL,
 worker name NOT NULL UNIQUE REFERENCES emo_rpc.bindings(login),
 worker_oid oid NOT NULL UNIQUE, leaf text NOT NULL UNIQUE,
 ca text NOT NULL UNIQUE CHECK(ca ~ '^sha256:[0-9a-f]{64}$'),
 coordinator text NOT NULL UNIQUE CHECK(coordinator ~ '^sha256:[0-9a-f]{64}$' AND ca<>coordinator),
 directory text NOT NULL UNIQUE CHECK(directory ~ '^/[^/]+(/[^/]+)*$' AND directory !~ '/\.{1,2}(/|$)'),
 PRIMARY KEY(life,revision),
 FOREIGN KEY(life,revision) REFERENCES emo_episode.views,
 FOREIGN KEY(agent,origin,revision) REFERENCES emo_store.core_frames,
 FOREIGN KEY(agent,derived,revision) REFERENCES emo_store.core_frames
);
CREATE TABLE emo_delivery.events(
 life bigint, revision bigint,
 seq bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
 committed_by text NOT NULL UNIQUE DEFAULT (pg_current_xact_id()::text),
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
 PRIMARY KEY(life,revision,stage),
 FOREIGN KEY(life,revision) REFERENCES emo_delivery.enrollment
);
CREATE UNIQUE INDEX one_report ON emo_delivery.events(report) WHERE stage='issue';
CREATE UNIQUE INDEX one_task ON emo_delivery.events(task) WHERE stage='issue';
CREATE UNIQUE INDEX one_attempt ON emo_delivery.events(attempt) WHERE stage='issue';
CREATE TABLE emo_delivery.retirements(
 life bigint, revision bigint, report text NOT NULL UNIQUE, task text NOT NULL UNIQUE,
 attempt text NOT NULL UNIQUE, basis text NOT NULL CHECK(basis IN ('never_consumed','completed_proposal')),
 facts jsonb NOT NULL, fingerprint text NOT NULL,
 committed_by text NOT NULL UNIQUE DEFAULT (pg_current_xact_id()::text),
 login name NOT NULL DEFAULT session_user, logged_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY (life,revision), FOREIGN KEY(life,revision) REFERENCES emo_delivery.enrollment
);

DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['principals','enrollment','events','retirements'] LOOP
   EXECUTE format('CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON emo_delivery.%I
     FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact()',t);
   EXECUTE format('CREATE TRIGGER no_truncate BEFORE TRUNCATE ON emo_delivery.%I
     FOR EACH STATEMENT EXECUTE FUNCTION emo_store.immutable_fact()',t);
 END LOOP;
END $$;

\ir authority.sql
\ir selection.sql
\ir slot.sql
\ir journal.sql
\ir reception.sql
REVOKE ALL ON ALL TABLES IN SCHEMA emo_delivery FROM PUBLIC;
REVOKE ALL ON ALL SEQUENCES IN SCHEMA emo_delivery FROM PUBLIC;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA emo_delivery FROM PUBLIC;
COMMIT;
