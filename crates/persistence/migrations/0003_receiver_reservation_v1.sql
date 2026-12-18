-- Opt-in at creation only. An unresolved effect occupies its entire scope.
-- Closing the local hand-off does not remove the reference to the live epoch.
ALTER TABLE agent_heads ADD UNIQUE (agent_id,branch_id,writer_epoch);
CREATE FUNCTION stable_head() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.agent_id,NEW.branch_id) IS DISTINCT FROM (OLD.agent_id,OLD.branch_id)
       OR NEW.writer_epoch < OLD.writer_epoch OR NEW.state_revision < OLD.state_revision THEN
        RAISE EXCEPTION 'scope and history cannot be replaced';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER stable_head BEFORE UPDATE ON agent_heads FOR EACH ROW EXECUTE FUNCTION stable_head();
CREATE TRIGGER keep_head BEFORE DELETE ON agent_heads FOR EACH ROW EXECUTE FUNCTION immutable_fact();

CREATE TABLE receiver_reservations (
    agent_id text NOT NULL, branch_id text NOT NULL, message_id text NOT NULL,
    issued_epoch bigint NOT NULL, holding_epoch bigint,
    revision bigint NOT NULL, original_digest bytea NOT NULL,
    connection_id text NOT NULL UNIQUE CHECK (connection_id ~ '^[a-f0-9]{64}$'),
    actuator_host text NOT NULL, actuator_boot text NOT NULL, pid_namespace text NOT NULL,
    actuator_uid bigint NOT NULL, actuator_pid integer NOT NULL CHECK (actuator_pid>0),
    process_start text NOT NULL, requested_ns bigint NOT NULL CHECK (requested_ns>0),
    retired_ticket bigint, exit_proof bytea, retired_at timestamptz,
    PRIMARY KEY (agent_id,branch_id),
    UNIQUE (actuator_host,actuator_boot,pid_namespace,actuator_pid,process_start),
    UNIQUE (agent_id,branch_id,message_id,issued_epoch,connection_id),
    UNIQUE (agent_id,branch_id,message_id,connection_id,actuator_host,actuator_boot,
            pid_namespace,actuator_uid,actuator_pid,process_start),
    CONSTRAINT live_writer FOREIGN KEY (agent_id,branch_id,holding_epoch)
        REFERENCES agent_heads (agent_id,branch_id,writer_epoch) ON UPDATE RESTRICT NOT DEFERRABLE,
    CHECK (CASE WHEN holding_epoch IS NOT NULL THEN
        holding_epoch=issued_epoch AND retired_ticket IS NULL AND exit_proof IS NULL AND retired_at IS NULL
      ELSE retired_ticket IS NOT NULL AND exit_proof IS NOT NULL AND retired_at IS NOT NULL
        AND exit_proof=sha256(original_digest || int8send(retired_ticket) || 'gone+unlocked'::bytea) END)
);
ALTER TABLE outbound_messages ADD UNIQUE (agent_id,branch_id,message_id,revision,digest);
ALTER TABLE receiver_reservations ADD FOREIGN KEY (agent_id,branch_id,message_id,revision,original_digest)
    REFERENCES outbound_messages (agent_id,branch_id,message_id,revision,digest);

-- Neither the old CLI nor the two-session guard supplies this binding.
ALTER TABLE dispatch_claims ADD COLUMN connection_id text NOT NULL,
    ADD FOREIGN KEY (agent_id,branch_id,message_id,claimed_epoch,connection_id)
        REFERENCES receiver_reservations (agent_id,branch_id,message_id,issued_epoch,connection_id);
ALTER TABLE dispatch_admissions ADD COLUMN connection_id text NOT NULL,
    ADD COLUMN boundary_proof bytea,
    ADD CONSTRAINT proven_boundary CHECK (CASE WHEN closed_by IS NULL THEN boundary_proof IS NULL
        ELSE boundary_proof IS NOT NULL AND octet_length(boundary_proof)=32 END),
    ADD FOREIGN KEY (agent_id,branch_id,message_id,connection_id,actuator_host,actuator_boot,
                     pid_namespace,actuator_uid,actuator_pid,process_start)
        REFERENCES receiver_reservations (agent_id,branch_id,message_id,connection_id,
            actuator_host,actuator_boot,pid_namespace,actuator_uid,actuator_pid,process_start);
-- Require the other half at COMMIT. Only this back-reference is deferred.
ALTER TABLE receiver_reservations ADD FOREIGN KEY (agent_id,branch_id,message_id)
    REFERENCES dispatch_admissions (agent_id,branch_id,message_id) DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE dispatch_receipts ADD CONSTRAINT no_reconciliation_v1 CHECK (false);
ALTER TABLE legacy_dispatch_claims ADD CHECK (false);

CREATE FUNCTION close_boundary_once() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.closed_by IS NOT NULL OR NEW.closed_by IS NULL
        OR to_jsonb(NEW) - ARRAY['closed_by','boundary_proof']
           IS DISTINCT FROM to_jsonb(OLD) - ARRAY['closed_by','boundary_proof'] THEN
        RAISE EXCEPTION 'invalid hand-off transition';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER close_once BEFORE UPDATE ON dispatch_admissions
    FOR EACH ROW EXECUTE FUNCTION close_boundary_once();
CREATE TRIGGER keep_boundary BEFORE DELETE ON dispatch_admissions
    FOR EACH ROW EXECUTE FUNCTION immutable_fact();

CREATE FUNCTION retire_receiver_once() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        IF NEW.holding_epoch IS NULL THEN RAISE EXCEPTION 'missing receiver'; END IF;
    ELSIF OLD.holding_epoch IS NULL OR NEW.holding_epoch IS NOT NULL
       OR to_jsonb(NEW) - ARRAY['holding_epoch','retired_ticket','exit_proof','retired_at']
          IS DISTINCT FROM to_jsonb(OLD) - ARRAY['holding_epoch','retired_ticket','exit_proof','retired_at']
       OR NOT EXISTS (SELECT FROM emo_store.dispatch_admissions d
            WHERE d.ticket=NEW.retired_ticket AND d.connection_id=NEW.connection_id
              AND (d.closed_by='gateway_boundary' OR
                   (d.closed_by='observed_exit' AND d.boundary_proof=NEW.exit_proof))) THEN
        RAISE EXCEPTION 'invalid receiver retirement';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER retire_once BEFORE INSERT OR UPDATE ON receiver_reservations
    FOR EACH ROW EXECUTE FUNCTION retire_receiver_once();
CREATE TRIGGER keep_receiver BEFORE DELETE ON receiver_reservations
    FOR EACH ROW EXECUTE FUNCTION immutable_fact();
CREATE TRIGGER no_truncate BEFORE TRUNCATE ON receiver_reservations EXECUTE FUNCTION immutable_fact();

-- Record the actual installation, including FK trigger enablement and internal
-- object identities. A partial rebuild or a logical restore is read-only evidence.
CREATE TABLE receiver_registration (
    singleton boolean PRIMARY KEY CHECK (singleton),
    system_identifier bigint NOT NULL, database_oid oid NOT NULL, database_name text NOT NULL,
    data_directory text NOT NULL, sockets text NOT NULL, anchored boolean NOT NULL,
    catalog_digest bytea NOT NULL, migration_digests bytea[] NOT NULL
);
CREATE TRIGGER registration_fact BEFORE UPDATE OR DELETE ON receiver_registration
    FOR EACH ROW EXECUTE FUNCTION immutable_fact();
CREATE TRIGGER keep_registration BEFORE TRUNCATE ON receiver_registration EXECUTE FUNCTION immutable_fact();
CREATE TRIGGER version_fact BEFORE UPDATE OR DELETE ON schema_versions
    FOR EACH ROW EXECUTE FUNCTION immutable_fact();

CREATE FUNCTION receiver_layout_digest() RETURNS bytea
LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    WITH relations AS (
        SELECT * FROM pg_class WHERE relnamespace='emo_store'::regnamespace
    ), objects(v) AS (
        SELECT json_build_array('rel',oid,relname,relpersistence,relkind,
                    CASE WHEN relkind='v' THEN pg_get_viewdef(oid) END)::text FROM relations
        UNION ALL
        SELECT json_build_array('col',attrelid,attnum,attname,atttypid,attnotnull,
                    attidentity,attgenerated,pg_get_expr(adbin,adrelid))::text
          FROM pg_attribute LEFT JOIN pg_attrdef ON attrelid=adrelid AND attnum=adnum
          WHERE attrelid IN (SELECT oid FROM relations) AND attnum>0 AND NOT attisdropped
        UNION ALL
        SELECT json_build_array('key',oid,conrelid,conname,convalidated,
                    pg_get_constraintdef(oid))::text
          FROM pg_constraint WHERE conrelid IN (SELECT oid FROM relations)
        UNION ALL
        SELECT json_build_array('index',indexrelid,indisready,indisvalid,
                    pg_get_indexdef(indexrelid))::text
          FROM pg_index WHERE indrelid IN (SELECT oid FROM relations)
        UNION ALL
        SELECT json_build_array('trigger',oid,tgrelid,tgname,tgenabled,
                    pg_get_triggerdef(oid))::text
          FROM pg_trigger WHERE tgrelid IN (SELECT oid FROM relations)
        UNION ALL
        SELECT json_build_array('fn',oid,pg_get_functiondef(oid))::text
          FROM pg_proc WHERE pronamespace='emo_store'::regnamespace
    )
    SELECT sha256(convert_to(json_agg(v ORDER BY v COLLATE "C")::text,'UTF8')) FROM objects
$$;

CREATE VIEW current_receiver_database AS
    SELECT r.* FROM receiver_registration r
    JOIN pg_catalog.pg_database d ON r.database_oid=d.oid
    WHERE r.system_identifier=(SELECT system_identifier FROM pg_catalog.pg_control_system())
      AND d.datname=current_database() AND r.database_name=current_database()
      AND r.data_directory=current_setting('data_directory')
      AND r.sockets=current_setting('unix_socket_directories')
      AND inet_server_addr() IS NULL AND current_setting('listen_addresses')=''
      AND NOT pg_is_in_recovery() AND current_setting('server_version_num')::integer/10000=17
      AND current_setting('fsync')='on' AND current_setting('full_page_writes')='on'
      AND current_setting('synchronous_commit')='on'
      AND current_setting('session_replication_role')='origin'
      AND r.catalog_digest=receiver_layout_digest()
      AND ARRAY(SELECT version FROM schema_versions ORDER BY version)=ARRAY[1,2,3]
      AND r.migration_digests=ARRAY(SELECT sql_digest FROM schema_versions ORDER BY version);

INSERT INTO receiver_registration
    SELECT true,(SELECT system_identifier FROM pg_catalog.pg_control_system()),d.oid,
        current_database(),current_setting('data_directory'),current_setting('unix_socket_directories'),
        to_regclass('emo_store.anchor_frames_v1') IS NOT NULL, receiver_layout_digest(),
        ARRAY(SELECT sql_digest FROM schema_versions ORDER BY version)
    FROM pg_catalog.pg_database d WHERE d.datname=current_database();
