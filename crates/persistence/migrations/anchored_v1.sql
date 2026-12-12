-- Only installed inside the first initialization transaction of a new store.
-- Existing foreign keys follow the physical frame key when the relation is renamed.
CREATE TABLE frame_storage_registration (
    profile text PRIMARY KEY CHECK (profile='anchored-v1'),
    sql_digest bytea NOT NULL CHECK (octet_length(sql_digest)=32)
);
CREATE TRIGGER immutable_fact BEFORE UPDATE OR DELETE ON frame_storage_registration
    FOR EACH ROW EXECUTE FUNCTION immutable_fact();
ALTER TABLE core_frames RENAME TO anchor_frames_v1;
ALTER TABLE anchor_frames_v1 RENAME COLUMN state_bytes TO literal_bytes;
ALTER TABLE anchor_frames_v1 ALTER COLUMN state_digest DROP EXPRESSION,
    ALTER COLUMN state_digest SET NOT NULL,
    ADD raw_size integer NOT NULL CHECK (raw_size >= 0),
    ADD anchor_revision bigint,
    ADD anchor_digest bytea,
    ADD starts integer[],
    ADD lengths integer[],
    ADD CHECK (octet_length(state_digest)=32),
    ADD CHECK (CASE WHEN anchor_revision IS NULL THEN
        anchor_digest IS NULL AND starts IS NULL AND lengths IS NULL AND octet_length(literal_bytes)=raw_size
    ELSE (revision-1)%64 <> 0 AND anchor_revision=revision-(revision-1)%64
        AND anchor_digest IS NOT NULL AND octet_length(anchor_digest)=32
        AND starts IS NOT NULL AND lengths IS NOT NULL END),
    ADD FOREIGN KEY (agent_id,branch_id,anchor_revision)
        REFERENCES anchor_frames_v1 (agent_id,branch_id,revision);

CREATE FUNCTION frame_bytes_v1(literals bytea, starts integer[], lengths integer[], raw_size integer,
    expected bytea, anchor bytea, anchor_hash bytea)
RETURNS bytea LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE SET search_path=pg_catalog,pg_temp AS $$
DECLARE result bytea; valid boolean; total bigint;
BEGIN
    IF starts IS NULL THEN
        result := literals;
    ELSE
        IF anchor IS NULL OR sha256(anchor) IS DISTINCT FROM anchor_hash OR
            array_ndims(starts) IS DISTINCT FROM 1 OR array_ndims(lengths) IS DISTINCT FROM 1 OR
            cardinality(starts) NOT BETWEEN 1 AND 4096 OR cardinality(starts) <> cardinality(lengths) THEN
            RAISE EXCEPTION 'invalid frame anchor or span list';
        END IF;
        -- Materialize compressed TOAST input once, before indexing multiple spans.
        anchor := anchor || ''::bytea;
        literals := literals || ''::bytea;
        SELECT sum(n),bool_and(p IS NOT NULL AND n IS NOT NULL AND n>0 AND
            CASE WHEN p>=0 THEN p::bigint+n<=octet_length(anchor)
                 ELSE (-1-p::bigint)+n<=octet_length(literals) END)
          INTO total,valid FROM unnest(starts,lengths) AS s(p,n);
        IF valid IS DISTINCT FROM true OR total IS DISTINCT FROM raw_size::bigint THEN
            RAISE EXCEPTION 'invalid frame span bounds';
        END IF;
        SELECT string_agg(CASE WHEN p>=0 THEN substr(anchor,p+1,n)
                           ELSE substr(literals,-p,n) END,''::bytea ORDER BY ord)
          INTO result FROM unnest(starts,lengths) WITH ORDINALITY AS s(p,n,ord);
    END IF;
    IF octet_length(result) IS DISTINCT FROM raw_size OR sha256(result) IS DISTINCT FROM expected THEN
        RAISE EXCEPTION 'materialized frame digest or size mismatch';
    END IF;
    RETURN result;
END $$;

CREATE VIEW core_frames AS
    SELECT f.agent_id,f.branch_id,f.revision,f.writer_epoch,f.commit_id,
        emo_store.frame_bytes_v1(f.literal_bytes,f.starts,f.lengths,f.raw_size,
            f.state_digest,a.literal_bytes,f.anchor_digest) AS state_bytes,f.state_digest
    FROM anchor_frames_v1 f LEFT JOIN anchor_frames_v1 a
        ON (a.agent_id,a.branch_id,a.revision,a.state_digest)=
            (f.agent_id,f.branch_id,f.anchor_revision,f.anchor_digest);

-- Verify original-byte identity within the original multi-object commit.
CREATE FUNCTION check_anchor_frame_v1() RETURNS trigger LANGUAGE plpgsql
SET search_path=pg_catalog,pg_temp AS $$
DECLARE basis bytea;
BEGIN
    IF NEW.anchor_revision IS NOT NULL THEN
        SELECT literal_bytes INTO STRICT basis FROM emo_store.anchor_frames_v1
         WHERE (agent_id,branch_id,revision)=(NEW.agent_id,NEW.branch_id,NEW.anchor_revision)
           AND state_digest=NEW.anchor_digest;
    END IF;
    PERFORM emo_store.frame_bytes_v1(NEW.literal_bytes,NEW.starts,NEW.lengths,NEW.raw_size,
        NEW.state_digest,basis,NEW.anchor_digest);
    RETURN NEW;
END $$;
CREATE TRIGGER check_anchor_frame_v1 BEFORE INSERT ON anchor_frames_v1
    FOR EACH ROW EXECUTE FUNCTION check_anchor_frame_v1();

-- Support simple raw SQL inserts from older writers with actual INSERT grants.
-- These exceptional writes store a single full frame; normal Store commits choose recipes.
CREATE FUNCTION insert_full_frame_v1() RETURNS trigger LANGUAGE plpgsql
SET search_path=pg_catalog,pg_temp AS $$
BEGIN
    IF NEW.state_digest IS NOT NULL THEN RAISE EXCEPTION 'state_digest is generated'; END IF;
    NEW.state_digest := sha256(NEW.state_bytes);
    INSERT INTO emo_store.anchor_frames_v1(agent_id,branch_id,revision,writer_epoch,commit_id,
        literal_bytes,state_digest,raw_size) VALUES(NEW.agent_id,NEW.branch_id,NEW.revision,
        NEW.writer_epoch,NEW.commit_id,NEW.state_bytes,NEW.state_digest,octet_length(NEW.state_bytes));
    RETURN NEW;
END $$;
CREATE TRIGGER insert_full_frame_v1 INSTEAD OF INSERT ON core_frames
    FOR EACH ROW EXECUTE FUNCTION insert_full_frame_v1();
