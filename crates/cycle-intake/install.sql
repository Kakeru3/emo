CREATE SCHEMA IF NOT EXISTS emo_cycle_intake;
CREATE TABLE IF NOT EXISTS emo_cycle_intake.cuts (
    agent_id text NOT NULL, branch_id text NOT NULL,
    cycle bigint NOT NULL CHECK(cycle > 0 AND emo_store.valid_counter(cycle)),
    ingest_cutoff bigint NOT NULL CHECK(ingest_cutoff >= 0),
    ordered_ids text[] NOT NULL CHECK(cardinality(ordered_ids) <= 32),
    PRIMARY KEY(agent_id, branch_id, cycle),
    FOREIGN KEY(agent_id, branch_id) REFERENCES emo_store.agent_heads
);
DO $$ BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_trigger WHERE tgrelid='emo_cycle_intake.cuts'::regclass AND tgname='immutable_fact') THEN
        CREATE TRIGGER immutable_fact BEFORE UPDATE OR DELETE ON emo_cycle_intake.cuts
        FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();
    END IF;
END $$;

-- Captures are attested independently of derived observations. Their receipt
-- never consumes an input journal sequence or alters a saved adoption cutoff.
CREATE TABLE IF NOT EXISTS emo_cycle_intake.captures (
    agent_id text NOT NULL, branch_id text NOT NULL, evidence_id text NOT NULL CHECK(emo_store.valid_id(evidence_id)),
    signed_original bytea NOT NULL,
    digest bytea GENERATED ALWAYS AS (sha256(signed_original)) STORED,
    PRIMARY KEY(agent_id,branch_id,evidence_id),
    FOREIGN KEY(agent_id,branch_id) REFERENCES emo_store.agent_heads
);
DO $$ BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_trigger WHERE tgrelid='emo_cycle_intake.captures'::regclass AND tgname='immutable_fact') THEN
        CREATE TRIGGER immutable_fact BEFORE UPDATE OR DELETE ON emo_cycle_intake.captures
        FOR EACH ROW EXECUTE FUNCTION emo_store.immutable_fact();
    END IF;
END $$;
