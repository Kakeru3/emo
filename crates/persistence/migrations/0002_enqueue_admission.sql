-- Claims remain immutable. An admission is a second, one-use local permission.
CREATE TABLE dispatch_admissions (
    ticket bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    message_id text NOT NULL,
    actuator_host text NOT NULL,
    actuator_boot text NOT NULL,
    pid_namespace text NOT NULL,
    actuator_uid bigint NOT NULL,
    actuator_pid integer NOT NULL,
    process_start text NOT NULL,
    closed_by text CHECK (closed_by IN ('gateway_boundary','observed_exit')),
    UNIQUE (agent_id,branch_id,message_id),
    FOREIGN KEY (agent_id,branch_id,message_id) REFERENCES dispatch_claims
);
CREATE UNIQUE INDEX one_open_local_enqueue ON dispatch_admissions (agent_id,branch_id)
    WHERE closed_by IS NULL;

CREATE FUNCTION lock_enqueue_scope(actor text, branch text) RETURNS void
LANGUAGE sql VOLATILE AS $$
    SELECT pg_advisory_xact_lock(hashtext('emo.enqueue/' || actor), hashtext(branch))
$$;
CREATE FUNCTION lock_acquiring_writer() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE previous_timeout text := current_setting('lock_timeout');
BEGIN
    PERFORM set_config('lock_timeout','1500ms',true);
    PERFORM emo_store.lock_enqueue_scope(NEW.agent_id, NEW.branch_id);
    PERFORM set_config('lock_timeout',previous_timeout,true);
    IF EXISTS (SELECT 1 FROM emo_store.dispatch_admissions
        WHERE agent_id=NEW.agent_id AND branch_id=NEW.branch_id AND closed_by IS NULL) THEN
        RAISE EXCEPTION 'unclosed local enqueue: recover the exact process boundary before takeover';
    END IF;
    RETURN NEW;
END;
$$;
-- The INSERT trigger also precedes the row lock for ON CONFLICT DO UPDATE.
-- Ordinary commits update revision and do not acquire this mutex.
CREATE TRIGGER acquiring_writer BEFORE INSERT ON agent_heads FOR EACH ROW
    EXECUTE FUNCTION lock_acquiring_writer();

-- Previously claimed messages may already have crossed a legacy gateway.
-- Preserve their delivery history and permanently exclude them from new admission.
CREATE TABLE legacy_dispatch_claims (
    agent_id text NOT NULL,
    branch_id text NOT NULL,
    message_id text NOT NULL,
    PRIMARY KEY (agent_id,branch_id,message_id),
    FOREIGN KEY (agent_id,branch_id,message_id) REFERENCES dispatch_claims
);
INSERT INTO legacy_dispatch_claims SELECT agent_id,branch_id,message_id FROM dispatch_claims;
CREATE TRIGGER immutable_fact BEFORE UPDATE OR DELETE ON legacy_dispatch_claims
    FOR EACH ROW EXECUTE FUNCTION immutable_fact();
