
CREATE TYPE vtxo_ban_status AS ENUM ('ban', 'ban_removed', 'ban_expired');
CREATE TABLE vtxo_ban (
	id            BIGSERIAL PRIMARY KEY,
	vtxo_id       TEXT NOT NULL REFERENCES vtxo(vtxo_id),
    status        vtxo_ban_status NOT NULL,
    created_at    TIMESTAMP WITH TIME ZONE NOT NULL,
    expires_at    TIMESTAMP WITH TIME ZONE NOT NULL,
	updated_at    TIMESTAMP WITH TIME ZONE NOT NULL
);

CREATE UNIQUE INDEX vtxo_ban_vtxo_id_uix ON vtxo_ban (vtxo_id) INCLUDE (status);

CREATE TABLE vtxo_ban_history (
    id                 BIGINT NOT NULL,
    vtxo_id            TEXT NOT NULL,
    status             vtxo_ban_status NOT NULL,
    created_at         TIMESTAMP WITH TIME ZONE NOT NULL,
    expires_at         TIMESTAMP WITH TIME ZONE NOT NULL,
    updated_at         TIMESTAMP WITH TIME ZONE NOT NULL,
    history_created_at TIMESTAMP WITH TIME ZONE DEFAULT (CURRENT_TIMESTAMP AT TIME ZONE 'UTC') NOT NULL
);

CREATE OR REPLACE FUNCTION vtxo_ban_update_trigger()
  RETURNS TRIGGER AS $$
BEGIN
    INSERT INTO vtxo_ban_history (
        id, vtxo_id, status,
        created_at, expires_at, updated_at
    ) VALUES (
        OLD.id, OLD.vtxo_id, OLD.status,
        OLD.created_at, OLD.expires_at, OLD.updated_at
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

CREATE TRIGGER vtxo_ban_update
    BEFORE UPDATE ON vtxo_ban
    FOR EACH ROW
    EXECUTE FUNCTION vtxo_ban_update_trigger();

