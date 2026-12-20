-- Retain the original receipt semantics and first-reception revision, but
-- require a registered recipient and a corresponding committed offer. Keep
-- the original function private to this fresh installation's owner.
ALTER FUNCTION emo_episode.accept(text) RENAME TO accept_record;
REVOKE ALL ON FUNCTION emo_episode.accept_record(text) FROM PUBLIC;

CREATE FUNCTION emo_episode.inbox() RETURNS TABLE(id text,sentence text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE lid bigint; e emo_delivery.enrollment;
BEGIN
 PERFORM emo_delivery.require_session();
 SELECT l.life INTO STRICT lid FROM emo_episode.lives l WHERE l.receiver=session_user;
 PERFORM pg_advisory_xact_lock(lid);
 PERFORM 1 FROM emo_store.agent_heads h WHERE EXISTS (
   SELECT FROM emo_delivery.enrollment q WHERE q.life=lid AND q.agent=h.agent_id
     AND h.branch_id IN(q.origin,q.derived)) ORDER BY h.branch_id FOR UPDATE;
 PERFORM emo_delivery.check_life(lid);
 FOR e IN SELECT q.* FROM emo_delivery.enrollment q JOIN emo_episode.candidates c USING(life,revision)
          WHERE q.life=lid LOOP
    PERFORM emo_delivery.authorize(e);
    IF NOT emo_delivery.offered(e)
       OR emo_delivery.source(e) IS NULL
    THEN RAISE EXCEPTION 'unresolved delivery for recipient'; END IF;
 END LOOP;
 RETURN QUERY SELECT c.id,c.sentence FROM emo_episode.candidates c
    JOIN emo_delivery.enrollment q USING(life,revision)
    WHERE c.life=lid AND c.sentence IS NOT NULL;
END $$;
CREATE OR REPLACE VIEW emo_episode.receiver_queue WITH(security_barrier=true) AS
 SELECT id,sentence FROM emo_episode.inbox();

CREATE FUNCTION emo_episode.accept(k text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE expected text; actual text;
BEGIN
 SELECT i.sentence INTO STRICT expected FROM emo_episode.inbox() i WHERE i.id=k;
 actual:=emo_episode.accept_record(k);
 IF actual IS DISTINCT FROM expected OR NOT EXISTS (
   SELECT FROM emo_episode.receptions r JOIN emo_episode.lives l USING(life)
   JOIN emo_episode.candidates c USING(life,id) WHERE r.id=k AND l.receiver=session_user
      AND r.recipient=l.receiver AND r.heard=expected AND r.revision>=c.revision
 ) THEN RAISE EXCEPTION 'receipt differs from selected span'; END IF;
 RETURN actual;
END $$;
REVOKE ALL ON FUNCTION emo_episode.inbox(),emo_episode.accept(text) FROM PUBLIC;
