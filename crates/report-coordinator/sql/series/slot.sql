-- Only immutable facts are part of a release. In particular, a reception
-- may be recorded after retirement and must not change this fingerprint.
CREATE FUNCTION emo_delivery.facts(e emo_delivery.enrollment)
RETURNS jsonb LANGUAGE sql STABLE SET search_path=pg_catalog,pg_temp AS $$
 SELECT jsonb_build_object(
   'registration',to_jsonb(e),
   'participants',(SELECT to_jsonb(l) FROM emo_episode.lives l WHERE l.life=e.life),
   'roles',(SELECT jsonb_agg(to_jsonb(p) ORDER BY p.duty COLLATE "C")
             FROM emo_delivery.principals p WHERE p.life=e.life),
   'events',(SELECT jsonb_agg(jsonb_build_object(
         'stage',x.stage,'seq',x.seq,'transaction',x.committed_by,'login',x.login,
         'report',x.report,'task',x.task,'attempt',x.attempt,
         'cancel_id',x.cancel_id,'generation',CASE WHEN x.stage='cancel'
             THEN convert_from(x.body,'UTF8')::jsonb->'generation' END,
         'body',encode(x.body_sha,'hex'),'payload',encode(x.payload_sha,'hex'),
         'blob',encode(x.blob_sha,'hex')) ORDER BY x.seq)
       FROM emo_delivery.events x WHERE (x.life,x.revision)=(e.life,e.revision)),
   'candidate',(SELECT jsonb_build_object('id',c.id,'sha256',encode(sha256(c.candidate),'hex'),
                   'span',encode(sha256(convert_to(c.sentence,'UTF8')),'hex'))
              FROM emo_episode.candidates c WHERE (c.life,c.revision)=(e.life,e.revision)))
$$;

CREATE FUNCTION emo_delivery.digest(f jsonb) RETURNS text LANGUAGE sql IMMUTABLE
SET search_path=pg_catalog,pg_temp AS $$
 SELECT 'sha256:'||encode(sha256(convert_to(f::text,'UTF8')),'hex')
$$;
CREATE FUNCTION emo_delivery.fingerprint() RETURNS text LANGUAGE sql SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $$
 SELECT emo_delivery.digest(emo_delivery.facts(emo_delivery.selected()))
$$;

-- An offer remains readable even if the publisher cancels after its
-- decision. Such a cancellation blocks release of the generation slot.
CREATE FUNCTION emo_delivery.offered(e emo_delivery.enrollment)
RETURNS boolean LANGUAGE sql STABLE SET search_path=pg_catalog,pg_temp AS $$
 WITH stages AS (
    SELECT x.*,convert_from(x.body,'UTF8')::jsonb AS doc FROM emo_delivery.events x
    WHERE (x.life,x.revision)=(e.life,e.revision)
 )
 SELECT EXISTS(
    SELECT FROM stages i JOIN stages c ON c.stage='consume'
    JOIN stages r ON r.stage='receive' JOIN stages d ON d.stage='decide'
    JOIN emo_episode.candidates a ON (a.life,a.revision)=(e.life,e.revision)
    WHERE i.stage='issue' AND i.seq<c.seq AND c.seq<r.seq AND r.seq<d.seq
      AND d.doc->>'reason'='offered' AND r.doc->>'reason'='eligible'
      AND r.blob IS NOT NULL AND r.payload IS NOT NULL
      AND r.doc#>>'{evidence,status}'='proposed' AND r.doc#>>'{evidence,reason}'='eligible'
      AND r.doc#>'{evidence,rpc_rejection}'='null'::jsonb
      AND r.doc#>>'{observed,envelope,payload_sha256}'='sha256:'||encode(r.payload_sha,'hex')
      AND a.id=i.report AND a.sentence IS NOT NULL
      AND NOT EXISTS(SELECT FROM stages bad WHERE
         (bad.report,bad.task,bad.attempt,bad.login) IS DISTINCT FROM (i.report,i.task,i.attempt,i.login)
         OR (bad.stage IN ('cancel','cancel_rpc') AND bad.seq<d.seq)))
$$;

-- Necessary conditions checked under the life lock, independent of the
-- publisher's replay. Missing, partial or contradictory rows yield no basis.
CREATE FUNCTION emo_delivery.basis(e emo_delivery.enrollment)
RETURNS text LANGUAGE sql STABLE SET search_path=pg_catalog,pg_temp AS $$
 WITH stages AS (
    SELECT x.*,convert_from(x.body,'UTF8')::jsonb AS doc FROM emo_delivery.events x
    WHERE (x.life,x.revision)=(e.life,e.revision)
 )
 SELECT CASE
   WHEN c.seq IS NULL AND r.seq IS NULL AND a.id IS NULL
      AND (d.doc->>'reason') IN ('advanced','logical_time','writer_changed','cancelled','expired_or_unknown_clock','inputs_changed')
      AND (t.seq IS NULL)=(n.seq IS NULL)
      AND coalesce(t.seq<d.seq,false)=(d.doc->>'reason'='cancelled')
      AND (t.seq IS NULL OR (i.seq<t.seq AND t.seq<n.seq))
   THEN 'never_consumed'
   WHEN t.seq IS NULL AND n.seq IS NULL AND emo_delivery.offered(e)
   THEN 'completed_proposal' END
 FROM stages i JOIN stages d ON d.stage='decide'
 LEFT JOIN stages c ON c.stage='consume'
 LEFT JOIN stages r ON r.stage='receive'
 LEFT JOIN stages t ON t.stage='cancel'
 LEFT JOIN stages n ON n.stage='cancel_rpc'
 LEFT JOIN emo_episode.candidates a ON (a.life,a.revision)=(e.life,e.revision)
 WHERE i.stage='issue' AND i.seq<d.seq AND NOT EXISTS (
    SELECT FROM stages bad WHERE (bad.report,bad.task,bad.attempt,bad.login)
       IS DISTINCT FROM (i.report,i.task,i.attempt,i.login))
$$;

-- Reconstruct occupancy from the append-only tables. A later revision can
-- never displace a pending earlier revision or conceal a broken release.
CREATE FUNCTION emo_delivery.occupant(lid bigint) RETURNS jsonb
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
DECLARE i emo_delivery.events; e emo_delivery.enrollment; t emo_delivery.retirements;
        prior bigint:=0; held jsonb; verified int:=0;
BEGIN
 FOR i IN SELECT * FROM emo_delivery.events WHERE life=lid AND stage='issue' ORDER BY seq LOOP
    IF held IS NOT NULL OR prior>=i.revision THEN RAISE EXCEPTION 'broken series order'; END IF;
    prior:=i.revision;
    SELECT * INTO STRICT e FROM emo_delivery.enrollment WHERE life=lid AND revision=prior;
    SELECT * INTO t FROM emo_delivery.retirements WHERE life=lid AND revision=prior;
    IF FOUND THEN
       IF (i.report,i.task,i.attempt,i.login) IS DISTINCT FROM (t.report,t.task,t.attempt,t.login)
         OR t.facts IS DISTINCT FROM emo_delivery.facts(e)
         OR t.fingerprint IS DISTINCT FROM emo_delivery.digest(t.facts)
         OR t.basis IS DISTINCT FROM emo_delivery.basis(e)
       THEN RAISE EXCEPTION 'inconsistent series retirement'; END IF;
       verified:=verified+1;
    ELSE
       SELECT jsonb_build_object('revision',prior,'report',i.report,
          'reason',CASE
            WHEN bool_or(stage='cancel') AND NOT bool_or(stage='cancel_rpc') THEN 'notification_pending'
            WHEN bool_or(stage='cancel') AND bool_or(stage='decide' AND convert_from(body,'UTF8')::jsonb->>'reason'='offered')
               THEN 'cancelled_after_offer'
            WHEN bool_or(stage='decide') THEN max(convert_from(body,'UTF8')::jsonb->>'reason') FILTER (WHERE stage='decide')
            WHEN bool_or(stage='cancel') THEN 'cancelled_awaiting_decision'
            WHEN bool_or(stage='receive') THEN 'awaiting_decision'
            WHEN bool_or(stage='consume') THEN 'consumed_pending'
            ELSE 'awaiting_delivery' END)
        INTO held FROM emo_delivery.events WHERE life=lid AND revision=prior;
    END IF;
 END LOOP;
 IF verified<>(SELECT count(*) FROM emo_delivery.retirements WHERE life=lid)
 THEN RAISE EXCEPTION 'orphan series retirement'; END IF;
 RETURN held;
END $$;

CREATE FUNCTION emo_delivery.disposition(expected text, reason text, close_slot boolean)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE e emo_delivery.enrollment; i emo_delivery.events; t emo_delivery.retirements;
        f jsonb; basis_now text; held jsonb;
BEGIN
 PERFORM emo_delivery.lock_life();
 e:=emo_delivery.selected();
 f:=emo_delivery.facts(e);
 basis_now:=emo_delivery.basis(e);
 IF expected IS DISTINCT FROM emo_delivery.digest(f) OR basis_now IS DISTINCT FROM reason
    OR emo_delivery.source(e) IS NULL THEN RAISE EXCEPTION 'series evidence changed'; END IF;
 held:=emo_delivery.occupant(e.life);
 SELECT * INTO t FROM emo_delivery.retirements x WHERE (x.life,x.revision)=(e.life,e.revision);
 IF close_slot AND NOT FOUND THEN
    SELECT * INTO STRICT i FROM emo_delivery.events x WHERE (x.life,x.revision,x.stage)=(e.life,e.revision,'issue');
    IF reason IS NULL OR held->>'report' IS DISTINCT FROM i.report
    THEN RAISE EXCEPTION 'series slot is not releasable'; END IF;
    INSERT INTO emo_delivery.retirements (life,revision,report,task,attempt,basis,facts,fingerprint)
    VALUES(e.life,e.revision,i.report,i.task,i.attempt,reason,f,expected) RETURNING * INTO t;
    held:=emo_delivery.occupant(e.life);
 END IF;
 RETURN jsonb_build_object('held_by',held,'retirement',CASE WHEN t.life IS NOT NULL THEN to_jsonb(t) END)::text;
END $$;
