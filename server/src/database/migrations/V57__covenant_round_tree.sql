-- Covenant (OP_TEMPLATEHASH) rounds store their vtxo tree in a dedicated
-- column instead of sharing the signed_tree blob, so the round type is
-- explicit in the row rather than sniffed from the encoding. Exactly one
-- of the two columns is set.

ALTER TABLE round ALTER COLUMN signed_tree DROP NOT NULL;

ALTER TABLE round ADD COLUMN covenant_tree BYTEA;

ALTER TABLE round ADD CONSTRAINT round_exactly_one_tree
	CHECK ((signed_tree IS NULL) != (covenant_tree IS NULL));


-- Whether a round participation should be included in a covenant round
-- rather than a signed round. Decided at submission time from the
-- client's protocol version and the server's round type config: covenant
-- rounds require clients that can decode covenant VTXOs. Pre-existing
-- rows were submitted by old clients, so they default to signed.
ALTER TABLE round_participation ADD COLUMN covenant BOOLEAN NOT NULL DEFAULT FALSE;
