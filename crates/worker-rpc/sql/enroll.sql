-- psql variables login, leaf, agent, branch. No password on the command line.
BEGIN;
INSERT INTO emo_rpc.bindings VALUES (:'login', :'leaf', :'agent', :'branch');
GRANT USAGE ON SCHEMA emo_rpc TO :"login";
GRANT SELECT ON emo_rpc.my_binding TO :"login";
COMMIT;
