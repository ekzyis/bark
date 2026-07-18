-- Store the protocol version a round participation was registered with.
-- Existing rows predate per-pver registration and default to the base version.
ALTER TABLE round_participation ADD COLUMN pver BIGINT NOT NULL DEFAULT 1;
