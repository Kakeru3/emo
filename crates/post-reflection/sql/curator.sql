-- One trusted source verifier in a dedicated local reference database. It can
-- read actor evidence across that database. Jobs are restricted to the single enrolled scope.
BEGIN;
INSERT INTO emo_reflection.curators VALUES(:'login',:'agent',:'branch',:'run');
GRANT USAGE ON SCHEMA emo_store,emo_reference_world,emo_reflection TO :"login";
GRANT SELECT ON ALL TABLES IN SCHEMA emo_store,emo_reference_world TO :"login";
GRANT SELECT ON emo_reflection.my_curator_scope TO :"login";
GRANT SELECT,INSERT ON emo_reflection.jobs TO :"login";
COMMIT;
