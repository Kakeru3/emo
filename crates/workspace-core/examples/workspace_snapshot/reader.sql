-- Inspect the connected identity, session, effective ACLs and table kinds.
-- Only these eight ordinary tables need SELECT. No schema change or writer guard.
WITH allowed(schema_name, table_name) AS (VALUES
    ('emo_store','agent_heads'),
    ('emo_store','core_frames'),
    ('emo_store','applied_inputs'),
    ('emo_store','input_journal'),
    ('emo_store','outbound_messages'),
    ('emo_store','dispatch_claims'),
    ('emo_store','dispatch_receipts'),
    ('emo_reference_world','receipts')
), app AS (
    SELECT oid, nspowner, nspname FROM pg_namespace
    WHERE nspname !~ '^pg_' AND nspname <> 'information_schema'
), relations AS (
    SELECT c.oid, c.relowner, c.relkind, c.relpersistence, c.relrowsecurity,
           a.table_name IS NOT NULL AS required
    FROM pg_class c
    JOIN app n ON n.oid=c.relnamespace
    LEFT JOIN allowed a ON a.schema_name=n.nspname::text AND a.table_name=c.relname::text
)
SELECT session_user=current_user AND current_user::text=$1
    AND current_database()::text=$2
    -- Connection checks the named socket locally. Only the administrator
    -- can compare the complete server-side directory list on this cluster.
    AND inet_client_addr() IS NULL AND inet_server_addr() IS NULL
    AND current_setting('listen_addresses')=''
    AND current_setting('port')='5432'
    AND current_setting('server_version_num')='170012'
    AND current_setting('fsync')='on'
    AND current_setting('synchronous_commit')='on'
    AND current_setting('full_page_writes')='on'
    AND current_setting('default_transaction_read_only')='on'
    AND current_setting('transaction_read_only')='on'
    AND NOT EXISTS (SELECT FROM pg_stat_activity
        WHERE datname=current_database() AND usename<>current_user)
    AND NOT EXISTS (SELECT FROM pg_prepared_xacts WHERE database=current_database())
    AND r.rolcanlogin AND NOT (r.rolsuper OR r.rolcreatedb OR r.rolcreaterole
         OR r.rolreplication OR r.rolbypassrls)
    AND NOT EXISTS (SELECT FROM pg_auth_members WHERE member=r.oid)
    AND NOT EXISTS (SELECT FROM pg_database WHERE datdba=r.oid)
    AND NOT has_database_privilege(current_database(),'CREATE,TEMPORARY,CONNECT WITH GRANT OPTION')
    AND NOT EXISTS (SELECT FROM app WHERE nspowner=r.oid
        OR has_schema_privilege(oid,'CREATE,USAGE WITH GRANT OPTION')
        OR (nspname NOT IN ('public','emo_store','emo_reference_world')
            AND has_schema_privilege(oid,'USAGE')))
    AND has_schema_privilege('emo_store','USAGE')
    AND has_schema_privilege('emo_reference_world','USAGE')
    AND to_regclass('emo_store.frame_storage_registration') IS NULL
    AND to_regclass('emo_store.receiver_registration') IS NULL
    AND (SELECT count(*) FROM relations WHERE required
        AND relkind='r' AND relpersistence='p' AND NOT relrowsecurity
        AND has_table_privilege(oid,'SELECT'))=(SELECT count(*) FROM allowed)
    AND NOT EXISTS (SELECT FROM relations WHERE relowner=r.oid
        OR (relkind IN ('r','p','v','m','f')
            AND (has_table_privilege(oid,'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN,SELECT WITH GRANT OPTION')
                OR has_any_column_privilege(oid,'UPDATE,INSERT,REFERENCES,SELECT WITH GRANT OPTION')
                OR (NOT required AND has_any_column_privilege(oid,'SELECT'))))
        OR (relkind='S' AND has_sequence_privilege(oid,'SELECT,USAGE,UPDATE')))
    AND NOT EXISTS (SELECT FROM pg_proc p JOIN app n ON p.pronamespace=n.oid
        WHERE p.proowner=r.oid OR has_function_privilege(p.oid,'EXECUTE WITH GRANT OPTION')
        OR (p.prosecdef AND has_function_privilege(p.oid,'EXECUTE')))
FROM pg_roles r WHERE r.rolname=current_user
