-- Verify the actual connected login. Registration cannot turn a broad database
-- credential into a bounded worker or read-only observer.
SELECT session_user=current_user
 AND NOT EXISTS (SELECT FROM pg_roles WHERE rolname=current_user AND
     (rolsuper OR rolcreaterole OR rolcreatedb OR rolreplication OR rolbypassrls))
 AND NOT EXISTS (SELECT FROM pg_auth_members WHERE member=current_user::regrole)
 AND NOT EXISTS (
    SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
    WHERE n.nspname IN('emo_store','emo_reference_world','emo_reflection','emo_annotation')
      AND c.relkind IN('r','p','v') AND
      (has_table_privilege(current_user,c.oid,'INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER') OR
       (has_table_privilege(current_user,c.oid,'SELECT') AND NOT
          ((n.nspname='emo_reflection' AND c.relname=CASE WHEN $1::boolean THEN 'work' ELSE 'history' END)
           OR (NOT $1 AND n.nspname='emo_annotation' AND c.relname IN ('my_targets','my_notes'))))))
 AND NOT EXISTS (SELECT FROM pg_namespace WHERE nspname IN
    ('emo_store','emo_reference_world','emo_reflection','emo_annotation')
    AND has_schema_privilege(current_user,oid,'CREATE'))
 AND has_function_privilege(current_user,'emo_reflection.append(text,bytea)','EXECUTE')=$1
 AND NOT EXISTS (SELECT FROM pg_proc f JOIN pg_namespace n ON n.oid=f.pronamespace
    WHERE n.nspname='emo_annotation' AND f.proname='append' AND has_function_privilege(current_user,f.oid,'EXECUTE'))
