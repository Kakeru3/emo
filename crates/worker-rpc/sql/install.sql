-- Run once as the trusted owner after store initialization in a dedicated database.
BEGIN;
CREATE SCHEMA emo_rpc;
REVOKE ALL ON SCHEMA emo_rpc FROM PUBLIC;
CREATE TABLE emo_rpc.bindings(
  login name PRIMARY KEY, leaf text NOT NULL UNIQUE CHECK (leaf ~ '^sha256:[0-9a-f]{64}$'),
  agent text NOT NULL, branch text NOT NULL,
  FOREIGN KEY(agent,branch) REFERENCES emo_store.agent_heads(agent_id,branch_id)
);
REVOKE ALL ON emo_rpc.bindings FROM PUBLIC;
CREATE VIEW emo_rpc.my_binding WITH(security_barrier=true) AS
  SELECT login,leaf,agent,branch FROM emo_rpc.bindings WHERE login=session_user;
REVOKE ALL ON emo_rpc.my_binding FROM PUBLIC;
COMMIT;
