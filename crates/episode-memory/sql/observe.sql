-- Enroll the existing read-only reflection observer for the same experiment.
BEGIN;
\ir observer_history.sql
GRANT USAGE ON SCHEMA emo_episode TO :"login";
GRANT SELECT ON emo_episode.observer_history TO :"login";
COMMIT;
