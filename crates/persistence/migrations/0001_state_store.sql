-- The migrator holds a transaction-scoped advisory lock and sets search_path.
CREATE FUNCTION valid_id(text) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
    RETURN $1 COLLATE "C" ~ '^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$';

CREATE FUNCTION valid_counter(bigint) RETURNS boolean
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
    RETURN $1 BETWEEN 0 AND 9007199254740991;

CREATE TABLE agent_heads (
    agent_id text NOT NULL CHECK (valid_id(agent_id)),
    branch_id text NOT NULL CHECK (valid_id(branch_id)),
    writer_epoch bigint NOT NULL CHECK (writer_epoch > 0 AND valid_counter(writer_epoch)),
    state_revision bigint NOT NULL DEFAULT 0 CHECK (valid_counter(state_revision)),
    latest_frame bigint GENERATED ALWAYS AS (nullif(state_revision, 0)) STORED,
    PRIMARY KEY (agent_id, branch_id)
);

CREATE TABLE core_frames (
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    revision bigint NOT NULL CHECK (revision > 0 AND valid_counter(revision)),
    writer_epoch bigint NOT NULL CHECK (writer_epoch > 0 AND valid_counter(writer_epoch)),
    commit_id text NOT NULL CHECK (valid_id(commit_id)),
    state_bytes bytea NOT NULL,
    state_digest bytea GENERATED ALWAYS AS (sha256(state_bytes)) STORED,
    PRIMARY KEY (agent_id, branch_id, revision),
    UNIQUE (agent_id, branch_id, commit_id),
    FOREIGN KEY (agent_id, branch_id) REFERENCES agent_heads
);

ALTER TABLE agent_heads ADD FOREIGN KEY (agent_id, branch_id, latest_frame)
    REFERENCES core_frames (agent_id, branch_id, revision);

CREATE TABLE input_journal (
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    record_id text NOT NULL CHECK (valid_id(record_id)),
    world_id text NOT NULL CHECK (valid_id(world_id)),
    world_epoch bigint NOT NULL CHECK (valid_counter(world_epoch)),
    world_boot_id text NOT NULL CHECK (valid_id(world_boot_id)),
    source_id text NOT NULL CHECK (valid_id(source_id)),
    source_boot_id text NOT NULL CHECK (valid_id(source_boot_id)),
    source_seq bigint NOT NULL CHECK (valid_counter(source_seq)),
    ingest_seq bigint GENERATED ALWAYS AS IDENTITY UNIQUE CHECK (valid_counter(ingest_seq)),
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    payload bytea NOT NULL,
    digest bytea GENERATED ALWAYS AS (sha256(payload)) STORED,
    PRIMARY KEY (agent_id, branch_id, record_id),
    FOREIGN KEY (agent_id, branch_id) REFERENCES agent_heads,
    UNIQUE (agent_id, branch_id, world_id, world_epoch, world_boot_id,
            source_id, source_boot_id, source_seq)
);

CREATE TABLE quarantined_inputs (
    quarantine_id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    record_id text NOT NULL CHECK (valid_id(record_id)),
    world_id text NOT NULL CHECK (valid_id(world_id)),
    world_epoch bigint NOT NULL CHECK (valid_counter(world_epoch)),
    world_boot_id text NOT NULL CHECK (valid_id(world_boot_id)),
    source_id text NOT NULL CHECK (valid_id(source_id)),
    source_boot_id text NOT NULL CHECK (valid_id(source_boot_id)),
    source_seq bigint NOT NULL CHECK (valid_counter(source_seq)),
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    payload bytea NOT NULL,
    digest bytea GENERATED ALWAYS AS (sha256(payload)) STORED,
    FOREIGN KEY (agent_id, branch_id) REFERENCES agent_heads
);

CREATE TABLE applied_inputs (
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    record_id text NOT NULL,
    revision bigint NOT NULL,
    position integer NOT NULL CHECK (position BETWEEN 0 AND 31),
    PRIMARY KEY (agent_id, branch_id, record_id),
    UNIQUE (agent_id, branch_id, revision, position),
    FOREIGN KEY (agent_id, branch_id, record_id) REFERENCES input_journal,
    FOREIGN KEY (agent_id, branch_id, revision) REFERENCES core_frames
);

CREATE TABLE outbound_messages (
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    message_id text NOT NULL CHECK (valid_id(message_id)),
    revision bigint NOT NULL,
    payload bytea NOT NULL,
    digest bytea GENERATED ALWAYS AS (sha256(payload)) STORED,
    PRIMARY KEY (agent_id, branch_id, message_id),
    FOREIGN KEY (agent_id, branch_id, revision) REFERENCES core_frames
);

-- A claim is durable uncertainty. A receipt is a separate immutable fact.
CREATE TABLE dispatch_claims (
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    message_id text NOT NULL,
    claimed_epoch bigint NOT NULL CHECK (claimed_epoch > 0 AND valid_counter(claimed_epoch)),
    claimed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (agent_id, branch_id, message_id),
    FOREIGN KEY (agent_id, branch_id, message_id) REFERENCES outbound_messages
);

CREATE TABLE dispatch_receipts (
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    message_id text NOT NULL,
    confirmed_epoch bigint NOT NULL CHECK (confirmed_epoch > 0 AND valid_counter(confirmed_epoch)),
    evidence bytea NOT NULL CHECK (octet_length(evidence) > 0),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (agent_id, branch_id, message_id),
    FOREIGN KEY (agent_id, branch_id, message_id) REFERENCES dispatch_claims
);

CREATE FUNCTION immutable_fact() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'historical records are append-only';
END
$$;
DO $$
DECLARE tab text;
BEGIN
    FOREACH tab IN ARRAY ARRAY['core_frames', 'input_journal', 'quarantined_inputs',
            'applied_inputs', 'outbound_messages', 'dispatch_claims', 'dispatch_receipts'] LOOP
        EXECUTE format('CREATE TRIGGER immutable_fact BEFORE UPDATE OR DELETE ON %I
                        FOR EACH ROW EXECUTE FUNCTION immutable_fact()', tab);
    END LOOP;
END
$$;
