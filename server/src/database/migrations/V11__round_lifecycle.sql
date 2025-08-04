
CREATE TYPE round_trigger AS ENUM('boot', 'interval', 'rpc');
CREATE TYPE round_status AS ENUM(
    'initiated',
    'collecting-payments',
    'signing-vtxo-tree',
    'signing-forfeits',
    'finished-empty',
    'finished-abandoned',
    'finished-success',
    'finished-error'
);

CREATE TABLE all_round_lifecycle (
    all_round_lifecycle_id BIGSERIAL NOT NULL PRIMARY KEY,
    triggered_by round_trigger NOT NULL,
    status round_status NOT NULL,
    attempt INTEGER NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    deleted_at TIMESTAMP WITH TIME ZONE
);

CREATE TABLE all_round_lifecycle_history (
    all_round_lifecycle_id BIGINT NOT NULL,
    triggered_by round_trigger NOT NULL,
    status round_status NOT NULL,
    attempt INTEGER NOT NULL,
    created_at TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
    deleted_at TIMESTAMP WITH TIME ZONE,
    history_created_at TIMESTAMP WITH TIME ZONE DEFAULT (CURRENT_TIMESTAMP AT TIME ZONE 'UTC') NOT NULL
);

CREATE OR REPLACE FUNCTION all_round_lifecycle_update_trigger()
  RETURNS TRIGGER AS $$
BEGIN
    INSERT INTO all_round_lifecycle_history (
        all_round_lifecycle_id, triggered_by, status, attempt,
        created_at, updated_at, deleted_at
    ) VALUES (
        OLD.all_round_lifecycle_id, OLD.triggered_by, OLD.status, OLD.attempt,
        OLD.created_at, OLD.updated_at, OLD.deleted_at
    );

    IF NEW.updated_at = OLD.updated_at THEN
        RAISE EXCEPTION 'updated_at must be updated';
    END IF;

    IF NEW.created_at <> OLD.created_at THEN
        RAISE EXCEPTION 'created_at cannot be updated';
    END IF;

    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER all_round_lifecycle_update
    BEFORE UPDATE ON all_round_lifecycle
    FOR EACH ROW
    EXECUTE FUNCTION all_round_lifecycle_update_trigger();


CREATE VIEW round_lifecycle AS
SELECT all_round_lifecycle_id AS round_lifecycle_id,
    triggered_by, status, attempt, created_at, updated_at
FROM all_round_lifecycle
WHERE deleted_at IS NULL;


DROP VIEW IF EXISTS round;

DELETE FROM all_round;
ALTER TABLE all_round ADD COLUMN all_round_lifecycle_id BIGINT NOT NULL
    REFERENCES all_round_lifecycle(all_round_lifecycle_id);

CREATE VIEW round AS
SELECT id,
       tx,
       signed_tree,
       nb_input_vtxos,
       connector_key,
       expiry,
       deleted_at,
       all_round_lifecycle_id AS round_lifecycle_id
FROM all_round WHERE deleted_at IS NULL;
