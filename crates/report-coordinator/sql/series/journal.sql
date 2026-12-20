-- The publisher is the same trusted Rust admission boundary as R3. Bind
-- every stage, including failure and late outcomes, to its selected request.
CREATE FUNCTION emo_delivery.append_event(
 kind text, data bytea, raw bytea, output_blob bytea, archive bytea, sentence text
) RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE e emo_delivery.enrollment; issuance emo_delivery.events; rx emo_delivery.events;
        b jsonb; m jsonb; doc jsonb; ended boolean; cancelled boolean; held jsonb;
BEGIN
 PERFORM emo_delivery.lock_life();
 e:=emo_delivery.selected();
 IF emo_delivery.source(e) IS NULL OR (SELECT preparing FROM emo_delivery.choice())
 THEN RAISE EXCEPTION 'series registration unavailable'; END IF;
 held:=emo_delivery.occupant(e.life);
 b:=convert_from(data,'UTF8')::jsonb;
 IF b#>'{check,heads,profile}' IS DISTINCT FROM emo_delivery.source(e)::jsonb->'profile' AND kind<>'cancel_rpc'
 THEN RAISE EXCEPTION 'wrong series registration'; END IF;
 IF kind='issue' THEN
    IF NOT emo_delivery.active(e) OR held IS NOT NULL
       OR EXISTS(SELECT FROM emo_delivery.events x WHERE x.life=e.life AND x.stage='issue' AND x.revision>=e.revision)
    THEN RAISE EXCEPTION 'series slot unavailable'; END IF;
    m:=b#>'{request,material}';
    IF raw IS NULL OR convert_from(raw,'UTF8')::jsonb IS DISTINCT FROM m->'task'
       OR m->>'id' IS DISTINCT FROM b->>'report'
       OR m#>>'{task,task_id}' IS DISTINCT FROM b->>'task'
       OR m#>>'{task,attempt_id}' IS DISTINCT FROM b->>'attempt'
       OR m#>'{task,state,state_revision}' IS DISTINCT FROM to_jsonb(e.revision)
       OR b->>'inputs' IS DISTINCT FROM e.directory||'/inputs'
    THEN RAISE EXCEPTION 'unbound series issuance'; END IF;
 ELSE
    SELECT * INTO STRICT issuance FROM emo_delivery.events x
       WHERE (x.life,x.revision,x.stage)=(e.life,e.revision,'issue');
    IF held->>'report' IS DISTINCT FROM issuance.report OR
       (issuance.report,issuance.task,issuance.attempt) IS DISTINCT FROM (b->>'report',b->>'task',b->>'attempt')
    THEN RAISE EXCEPTION 'wrong or retired series request'; END IF;
 END IF;
 SELECT count(*) FILTER(WHERE x.stage='decide')>0,count(*) FILTER(WHERE x.stage='cancel')>0
   INTO ended,cancelled FROM emo_delivery.events x WHERE (x.life,x.revision)=(e.life,e.revision);
 IF kind='consume' AND (ended OR cancelled OR NOT emo_delivery.active(e))
 THEN RAISE EXCEPTION 'closed series request'; END IF;
 IF kind='cancel_rpc' AND NOT cancelled THEN RAISE EXCEPTION 'no cancellation'; END IF;
 IF kind='receive' THEN
    IF NOT EXISTS(SELECT FROM emo_delivery.events x WHERE (x.life,x.revision,x.stage)=(e.life,e.revision,'consume'))
       OR ended IS DISTINCT FROM (b->>'reason'='after_closure')
    THEN RAISE EXCEPTION 'no delivery right or inconsistent late receipt'; END IF;
 END IF;
 IF archive IS NOT NULL OR sentence IS NOT NULL OR (kind='decide' AND b->>'reason'='offered') THEN
    IF kind<>'decide' OR sentence IS NULL OR archive IS NULL OR b->>'reason' IS DISTINCT FROM 'offered'
       OR cancelled OR ended OR NOT emo_delivery.active(e)
    THEN RAISE EXCEPTION 'invalid series offer'; END IF;
    SELECT * INTO STRICT rx FROM emo_delivery.events x WHERE (x.life,x.revision,x.stage)=(e.life,e.revision,'receive');
    doc:=convert_from(archive,'UTF8')::jsonb;
    m:=convert_from(issuance.body,'UTF8')::jsonb#>'{request,material}';
    IF rx.blob IS NULL OR convert_from(rx.body,'UTF8')::jsonb->>'reason' IS DISTINCT FROM 'eligible'
       OR doc->'actual_material' IS DISTINCT FROM m
       OR doc#>'{worker,worker_result}' IS DISTINCT FROM convert_from(rx.payload,'UTF8')::jsonb
       OR doc#>>'{worker,candidate_utf8_json}' IS DISTINCT FROM convert_from(rx.blob,'UTF8')
    THEN RAISE EXCEPTION 'series offer differs from receipt'; END IF;
    IF NOT emo_episode.offer(issuance.report,e.revision,archive,sentence)
    THEN RAISE EXCEPTION 'unexpected prior series offer'; END IF;
 END IF;
 INSERT INTO emo_delivery.events(life,revision,stage,body,payload,blob,report,task,attempt,cancel_id)
 VALUES(e.life,e.revision,kind,data,raw,output_blob,b->>'report',b->>'task',b->>'attempt',b->>'cancel_id');
END $$;
