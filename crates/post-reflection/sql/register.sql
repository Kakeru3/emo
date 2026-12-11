-- Run as schema owner with a fresh unprivileged login and explicit participant scope.
BEGIN;
INSERT INTO emo_reflection.principals VALUES(:'login',:'agent',:'branch',:'run',CASE WHEN :'producer'::boolean THEN 'produce' ELSE 'observe' END);
GRANT USAGE ON SCHEMA emo_reflection TO :"login";
\if :producer
GRANT SELECT ON emo_reflection.work TO :"login";
GRANT EXECUTE ON FUNCTION emo_reflection.append(text,bytea) TO :"login";
\else
GRANT SELECT ON emo_reflection.history TO :"login";
\endif
COMMIT;
