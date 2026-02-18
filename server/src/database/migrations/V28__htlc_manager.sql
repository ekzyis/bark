--
-- HTLC Manager tables
--

-- Table to track all HTLCs (both Ark and CLN)
CREATE TABLE htlc (
	id BIGSERIAL PRIMARY KEY,
	payment_hash TEXT NOT NULL,
	amount BIGINT NOT NULL,
	expiry BIGINT NOT NULL,
	direction TEXT NOT NULL CHECK (direction IN ('incoming', 'outgoing')),
	kind TEXT NOT NULL CHECK (kind IN ('ark', 'cln')),
	kind_data TEXT NOT NULL,
	vtxo_id TEXT UNIQUE,
	created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
	-- Constraint: vtxo_id must be set for ark HTLCs
	CHECK (
		(kind = 'ark' AND vtxo_id IS NOT NULL) OR
		(kind = 'cln' AND vtxo_id IS NULL)
	)
);

CREATE INDEX htlc_payment_hash_idx ON htlc(payment_hash);
CREATE INDEX htlc_vtxo_id_idx ON htlc(vtxo_id);

-- Table to store hashes (both payment hashes for Lightning HTLCs and forfeit hashes for hArk)
-- This table tracks two kinds of hashes:
-- 1. Lightning HTLC payment hashes (kind='ln'): payment_hash = hash(preimage)
--    - preimage is NULL until revealed by the recipient
-- 2. hArk forfeit hashes (kind='hark'): forfeit_hash = hash(preimage)
--    - preimage is stored immediately but not revealed to client until forfeit conditions are met
-- The 'hash' column contains either a payment_hash (for ln) or forfeit_hash (for hark)
CREATE TABLE hash (
	hash TEXT PRIMARY KEY,
	preimage TEXT,
	revealed_at TIMESTAMPTZ,
	kind TEXT NOT NULL CHECK (kind IN ('ln', 'hark')),
	created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Table to track HTLC events for subscription
CREATE TABLE htlc_events (
	checkpoint BIGSERIAL PRIMARY KEY,
	event_type TEXT NOT NULL CHECK (event_type IN ('htlc_created', 'htlc_deleted', 'preimage_revealed')),
	htlc_id BIGINT,
	payment_hash TEXT NOT NULL,
	-- Fields for htlc_created and htlc_deleted events
	direction TEXT CHECK (direction IN ('incoming', 'outgoing')),
	amount BIGINT,
	expiry BIGINT,
	created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
	-- Constraint: preimage_revealed has no htlc data, htlc_created/deleted must have all htlc data
	CHECK (
		(event_type = 'preimage_revealed' AND htlc_id IS NULL AND direction IS NULL AND amount IS NULL AND expiry IS NULL) OR
		(event_type IN ('htlc_created', 'htlc_deleted') AND htlc_id IS NOT NULL AND direction IS NOT NULL AND amount IS NOT NULL AND expiry IS NOT NULL)
	)
);

CREATE INDEX htlc_events_checkpoint_idx ON htlc_events(checkpoint);
