-- Owner once per agent, before capture. Grant no direct offer privilege.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL search_path=pg_catalog,pg_temp;
SET LOCAL lock_timeout='5s';
SET LOCAL statement_timeout='10s';
SET LOCAL synchronous_commit=on;
LOCK TABLE emo_episode.lives IN SHARE ROW EXCLUSIVE MODE;
INSERT INTO emo_episode.lives(agent,branch,run,actor,publisher,speaker,receiver)
VALUES(:'agent',:'branch',:'run',:'actor',:'publisher',:'speaker',:'receiver');

INSERT INTO emo_delivery.principals(life,duty,login,role_oid)
 SELECT l.life,d.duty,d.login,r.oid FROM emo_episode.lives l
 CROSS JOIN LATERAL (VALUES ('actor',l.actor),('publisher',l.publisher),
                 ('speaker',l.speaker),('receiver',l.receiver)) AS d(duty,login)
 JOIN pg_roles r ON r.rolname=d.login WHERE l.publisher=:'publisher';

GRANT USAGE ON SCHEMA emo_episode TO :"actor",:"publisher",:"receiver",:"speaker";
GRANT SELECT ON emo_episode.my_scope,emo_episode.my_records,emo_episode.my_views,emo_episode.my_reports TO :"actor",:"publisher";
GRANT EXECUTE ON FUNCTION emo_episode.recall(text,text,bigint,bigint) TO :"actor";
GRANT EXECUTE ON FUNCTION emo_episode.speak(text,text) TO :"speaker";
GRANT SELECT ON emo_episode.receiver_queue TO :"receiver";
GRANT EXECUTE ON FUNCTION emo_episode.inbox(),emo_episode.accept(text) TO :"receiver";
GRANT USAGE ON SCHEMA emo_delivery TO :"publisher";
GRANT SELECT ON emo_delivery.my_events,emo_delivery.my_archive TO :"publisher";
GRANT EXECUTE ON FUNCTION emo_delivery.select_revision(bigint,boolean),
    emo_delivery.choice(),emo_delivery.lock_life(),emo_delivery.coordinates(),
    emo_delivery.append_event(text,bytea,bytea,bytea,bytea,text),
    emo_delivery.fingerprint(),emo_delivery.disposition(text,text,boolean) TO :"publisher";
SELECT emo_delivery.check_life(l.life) FROM emo_episode.lives l WHERE l.publisher=:'publisher';
COMMIT;
