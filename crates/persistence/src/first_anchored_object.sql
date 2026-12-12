-- New PG17 databases have an empty public schema. Namespace dependencies include
-- tables, functions, types and other schema members even without USAGE or SELECT.
SELECT pg_catalog.current_database()::text, candidate.description
FROM (
    SELECT pg_catalog.pg_describe_object('pg_catalog.pg_namespace'::regclass, n.oid, 0) AS description
    FROM pg_catalog.pg_namespace AS n
    WHERE n.nspname NOT IN ('pg_catalog', 'pg_toast', 'information_schema', 'public')
      AND n.nspname !~ '^pg_(toast_)?temp_[0-9]+$'

    UNION ALL
    SELECT pg_catalog.pg_describe_object(d.classid, d.objid, d.objsubid)
    FROM pg_catalog.pg_depend AS d
    JOIN pg_catalog.pg_namespace AS n ON n.oid = d.refobjid
    WHERE d.refclassid = 'pg_catalog.pg_namespace'::regclass AND n.nspname = 'public'
      AND d.classid <> 'pg_catalog.pg_default_acl'::regclass

    UNION ALL
    SELECT pg_catalog.pg_describe_object('pg_catalog.pg_extension'::regclass, oid, 0)
    FROM pg_catalog.pg_extension WHERE extname <> 'plpgsql'

    UNION ALL
    SELECT pg_catalog.pg_describe_object('pg_catalog.pg_largeobject'::regclass, oid, 0)
    FROM pg_catalog.pg_largeobject_metadata

    UNION ALL
    SELECT pg_catalog.pg_describe_object('pg_catalog.pg_publication'::regclass, oid, 0)
    FROM pg_catalog.pg_publication

    -- Subscriptions are stored cluster-wide. Their names and home database IDs
    -- are public metadata even when the initializer does not own them.
    UNION ALL
    SELECT pg_catalog.format('subscription %I', s.subname)
    FROM pg_catalog.pg_subscription AS s
    JOIN pg_catalog.pg_database AS db ON db.oid = s.subdbid
    WHERE db.datname = pg_catalog.current_database()

    UNION ALL
    SELECT pg_catalog.pg_describe_object('pg_catalog.pg_event_trigger'::regclass, oid, 0)
    FROM pg_catalog.pg_event_trigger

    UNION ALL
    SELECT pg_catalog.pg_describe_object('pg_catalog.pg_foreign_data_wrapper'::regclass, oid, 0)
    FROM pg_catalog.pg_foreign_data_wrapper
) AS candidate
LIMIT 1
