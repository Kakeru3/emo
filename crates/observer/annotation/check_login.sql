-- Runtime credentials have no table access to actor persistence or private
-- annotation inputs. SET ROLE, administrative identities and schema ownership
-- are outside the local operator profile. Fresh logins have only public rights
-- plus explicit grants on the two scoped views (and the writer function).
SELECT current_user <> session_user OR EXISTS (
    SELECT FROM pg_roles WHERE rolname=current_user AND
        (rolsuper OR rolcreaterole OR rolcreatedb OR rolreplication OR rolbypassrls)
) OR EXISTS (
    SELECT FROM pg_auth_members WHERE member=current_user::regrole
) OR EXISTS (
    SELECT FROM pg_namespace n WHERE n.nspname IN ('emo_store','emo_reference_world','emo_annotation')
        AND has_schema_privilege(current_user,n.oid,'CREATE')
) OR EXISTS (
    SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
    WHERE (n.nspname IN ('emo_store','emo_reference_world') OR (n.nspname='emo_annotation' AND c.relname NOT IN ('my_notes','my_targets')))
        AND c.relkind IN ('r','p','v','m')
        AND (has_table_privilege(current_user,c.oid,'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER,REFERENCES')
            OR has_any_column_privilege(current_user,c.oid,'SELECT,INSERT,UPDATE,REFERENCES'))
)
