-- Covenant (OP_TEMPLATEHASH) rounds store their vtxo tree in a dedicated
-- column instead of sharing the signed_tree blob, so the round type is
-- explicit in the row rather than sniffed from the encoding. Exactly one
-- of the two columns is set.

ALTER TABLE round ALTER COLUMN signed_tree DROP NOT NULL;

ALTER TABLE round ADD COLUMN covenant_tree BYTEA;

ALTER TABLE round ADD CONSTRAINT round_exactly_one_tree
	CHECK ((signed_tree IS NULL) != (covenant_tree IS NULL));
