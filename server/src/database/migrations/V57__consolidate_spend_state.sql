-- Consolidate the spend_state enum into the single state model used by every
-- flow.
--
-- Old values that survived as-is: 'spendable', 'spent', 'pool'.
-- Renames:
--   'unclaimed'           -> 'hark-unclaimed'  (arkoor-out until unlock preimage)
--   'htlc-recv-unclaimed' -> 'ln-unclaimed'    (lightning-recv HTLC until claim)
--   'unregistered'        -> 'awaiting-board-registration' (board flow entry)
-- Merges into 'forfeited':
--   'round-forfeit', 'offboard-forfeit', 'offboard-connector'
-- Merges into 'spent':
--   'ln-spent'
--
-- Postgres does not support DROP VALUE on an enum, so we swap the type: create
-- the new enum, cast every consuming column with a CASE mapping, then drop the
-- old type.

CREATE TYPE spend_state_new AS ENUM (
	'spendable',
	'spent',
	'hark-unclaimed',
	'ln-unclaimed',
	'forfeited',
	'pool',
	'awaiting-board-registration'
);

ALTER TABLE vtxo
	ALTER COLUMN spend_state TYPE spend_state_new
	USING (
		CASE spend_state::text
			WHEN 'spendable'           THEN 'spendable'
			WHEN 'spent'               THEN 'spent'
			WHEN 'pool'                THEN 'pool'
			WHEN 'unclaimed'           THEN 'hark-unclaimed'
			WHEN 'htlc-recv-unclaimed' THEN 'ln-unclaimed'
			WHEN 'round-forfeit'       THEN 'forfeited'
			WHEN 'offboard-forfeit'    THEN 'forfeited'
			WHEN 'offboard-connector'  THEN 'forfeited'
			WHEN 'ln-spent'            THEN 'spent'
			WHEN 'unregistered'        THEN 'awaiting-board-registration'
		END::spend_state_new
	);

ALTER TABLE vtxo_history
	ALTER COLUMN spend_state TYPE spend_state_new
	USING (
		CASE spend_state::text
			WHEN 'spendable'           THEN 'spendable'
			WHEN 'spent'               THEN 'spent'
			WHEN 'pool'                THEN 'pool'
			WHEN 'unclaimed'           THEN 'hark-unclaimed'
			WHEN 'htlc-recv-unclaimed' THEN 'ln-unclaimed'
			WHEN 'round-forfeit'       THEN 'forfeited'
			WHEN 'offboard-forfeit'    THEN 'forfeited'
			WHEN 'offboard-connector'  THEN 'forfeited'
			WHEN 'ln-spent'            THEN 'spent'
			WHEN 'unregistered'        THEN 'awaiting-board-registration'
		END::spend_state_new
	);

DROP TYPE spend_state;
ALTER TYPE spend_state_new RENAME TO spend_state;
