-- Operator supplies psql variables login, author, agent, branch, run, writer
-- for a fresh LOGIN without other grants or memberships.
BEGIN;
INSERT INTO emo_annotation.principals(login,author_id,agent_id,branch_id,run_id,may_append)
VALUES (:'login',:'author',:'agent',:'branch',:'run',:'writer'::boolean);
GRANT USAGE ON SCHEMA emo_annotation TO :"login";
GRANT SELECT ON emo_annotation.my_notes, emo_annotation.my_targets TO :"login";
\if :writer
GRANT EXECUTE ON FUNCTION emo_annotation.append(text,text,text,bigint,text,uuid,uuid,text,text,numeric,uuid) TO :"login";
\endif
COMMIT;
