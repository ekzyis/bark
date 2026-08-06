-- Transactions that have been handed to the TxNursery for broadcast.
--
-- Every tx in here is expected to confirm before
-- must_confirm_before_height. The nursery keeps rebroadcasting it and
-- warns the operator when the deadline passes without a confirmation.
-- The operator can silence the warnings by admitting defeat, which sets
-- abandoned_at and makes the nursery give up on the tx.

CREATE TYPE nursery_tx_kind AS ENUM ('round', 'offboard', 'vtxopool', 'internal');

CREATE TABLE nursery_tx (
	id bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
	txid TEXT UNIQUE NOT NULL,
	kind nursery_tx_kind NOT NULL,
	tx bytea NOT NULL,
	must_confirm_before_height INTEGER NOT NULL,
	confirmed_at_height INTEGER,
	-- The current CPFP fee-bump child, if any. The raw child tx is kept
	-- so it can be rebroadcast (as a package with its parent) without
	-- the wallet, and the package fee/feerate feed the RBF floor of the
	-- next bump.
	last_bump_txid TEXT,
	last_bump_tx bytea,
	bump_count INTEGER NOT NULL DEFAULT 0,
	last_bump_height INTEGER,
	last_bump_package_fee BIGINT,
	last_bump_package_feerate BIGINT,
	abandoned_at timestamp with time zone,
	created_at timestamp with time zone NOT NULL,
	updated_at timestamp with time zone NOT NULL
);
