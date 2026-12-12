-- An explicitly provisioned application DB on PostgreSQL 17. Check effective
-- privileges, including PUBLIC and column ACLs, even without schema USAGE.
WITH me AS (
    SELECT * FROM pg_roles WHERE rolname=session_user
), app AS (
    SELECT * FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname<>'information_schema'
), objects AS (
    SELECT c.* FROM pg_class c JOIN app ON app.oid=c.relnamespace
)
SELECT
    current_database()::text=$1 AND session_user::text=$2 AND current_user=session_user
    AND system_user='scram-sha-256:'||session_user::text
    AND current_setting('server_version_num')::int BETWEEN 170000 AND 179999
    AND current_setting('transaction_read_only')='off'
    AND me.rolcanlogin AND NOT (me.rolsuper OR me.rolcreatedb OR me.rolcreaterole OR
        me.rolreplication OR me.rolbypassrls OR me.rolinherit)
    AND NOT EXISTS (SELECT 1 FROM pg_auth_members WHERE member=me.oid)
    AND NOT EXISTS (SELECT 1 FROM pg_database WHERE datdba=me.oid)
    AND NOT has_database_privilege(current_database(),'CREATE,TEMPORARY')
    AND NOT EXISTS (SELECT 1 FROM app WHERE nspowner=me.oid OR has_schema_privilege(oid,'CREATE')
        OR (nspname NOT IN ('public','emo_rpc') AND has_schema_privilege(oid,'USAGE')))
    AND NOT EXISTS (SELECT 1 FROM objects WHERE relowner=me.oid
        OR (relkind IN ('r','v','m','p','f') AND (
            has_table_privilege(oid,'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')
            OR has_any_column_privilege(oid,'INSERT,UPDATE,REFERENCES')
            OR (oid<>'emo_rpc.my_binding'::regclass AND has_any_column_privilege(oid,'SELECT'))))
        OR (relkind='S' AND has_sequence_privilege(oid,'USAGE,SELECT,UPDATE')))
    AND NOT EXISTS (SELECT 1 FROM pg_proc p JOIN app ON app.oid=p.pronamespace
        WHERE p.proowner=me.oid OR (p.prosecdef AND has_function_privilege(p.oid,'EXECUTE')))
    AND (SELECT count(*)=1 AND bool_and(login=session_user AND leaf=$3 AND agent=$4 AND branch=$5)
         FROM emo_rpc.my_binding)
FROM me
