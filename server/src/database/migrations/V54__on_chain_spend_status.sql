-- Track when a VTXO's lineage is dead from an on-chain spend.
-- onchain_dead_by_txid is the responsible on-chain txid: equal to
-- onchain_spent_txid on the directly-spent row, and the ancestor's
-- spending txid on forfeit descendants (cascaded down oor_spent_txid).
-- One column lets check_spendable answer "is this dead?" with a single
-- predicate; telemetry splits root vs descendant by comparing against
-- onchain_spent_txid.
--
-- Continuation case: when the spending txid matches the vtxo's
-- oor_spent_txid, only the directly-spent row is dead; its forfeit
-- descendants are alive on the newly confirmed tx.

-- Classify the on-chain spend on the directly-spent vtxo:
--   - continuation: server progressed the vtxo via an OOR (forfeit) tx,
--   - swept:        server claimed the output back to its drain address,
--   - exited:       user unilaterally exited.
-- The kind lives only on the row with onchain_spent_height IS NOT NULL.
CREATE TYPE onchain_spent_kind AS ENUM ('continuation', 'swept', 'exited');

ALTER TABLE vtxo ADD COLUMN onchain_dead_by_txid TEXT;
ALTER TABLE vtxo ADD COLUMN onchain_spent_kind onchain_spent_kind;
ALTER TABLE vtxo_history ADD COLUMN onchain_dead_by_txid TEXT;
ALTER TABLE vtxo_history ADD COLUMN onchain_spent_kind TEXT;

-- Used by the cascade to find rows already marked dead by this txid
-- (see register_vtxo_spend, propagate_onchain_dead, reorg_frontier).
CREATE INDEX vtxo_onchain_dead_by_txid_ix
	ON vtxo (onchain_dead_by_txid)
	WHERE onchain_dead_by_txid IS NOT NULL;

-- Queries: set_onchain_spent_kind (WHERE onchain_spent_txid = $1),
--   get_unresolved_onchain_spent_txids,
--   register_vtxo_spend cascade lookups.
CREATE INDEX vtxo_onchain_spent_txid_ix
	ON vtxo (onchain_spent_txid)
	WHERE onchain_spent_txid IS NOT NULL;

-- Queries: get_vtxo_metrics expired unspent
--   (WHERE expiry <= $1 AND onchain_dead_by_txid IS NULL → index-only scan with INCLUDE amount).
CREATE INDEX vtxo_unspent_expiry_ix
	ON vtxo (expiry) INCLUDE (amount)
	WHERE onchain_dead_by_txid IS NULL;

-- Queries: propagate_onchain_dead lock (WHERE oor_spent_txid = ANY(...)),
--   propagate_onchain_dead cascade (parent.oor_spent_txid = ANY(...)),
--   register_vtxo_spend cascade descendant lookup.
CREATE INDEX vtxo_oor_spent_txid_ix
	ON vtxo (oor_spent_txid)
	WHERE oor_spent_txid IS NOT NULL;

-- Queries: get_vtxo_metrics on-chain spend volume/count
--   (WHERE onchain_spent_height IS NOT NULL GROUP BY onchain_spent_kind → index-only scan with INCLUDE amount).
CREATE INDEX vtxo_onchain_spent_kind_amount_ix
	ON vtxo (onchain_spent_kind) INCLUDE (amount)
	WHERE onchain_spent_height IS NOT NULL;

-- Queries: get_vtxo_metrics volume by spend_state
--   (GROUP BY spend_state → index-only scan with INCLUDE amount).
CREATE INDEX vtxo_spend_state_amount_ix
	ON vtxo (spend_state) INCLUDE (amount);

-- Queries: get_vtxo_metrics active vtxo totals
--   (WHERE onchain_dead_by_txid IS NULL → index-only scan on amount).
CREATE INDEX vtxo_amount_ix
	ON vtxo (amount)
	WHERE onchain_dead_by_txid IS NULL;

-- Recreate the trigger to mirror onchain_dead_by_txid in vtxo_history.
CREATE OR REPLACE FUNCTION vtxo_update_trigger()
  RETURNS TRIGGER AS $$
BEGIN
	INSERT INTO vtxo_history (
		id, vtxo_id, vtxo_txid, vtxo, expiry, exit_delta, policy_type, policy,
		server_pubkey, amount, anchor_point,
		oor_spent_txid, spent_in_round, offboarded_in,
		lightning_htlc_subscription_id, banned_until_height,
		spend_state,
		frontier_at, confirmed_height, onchain_spent_height, onchain_spent_txid,
		onchain_dead_by_txid, onchain_spent_kind,
		created_at, updated_at
	) VALUES (
		OLD.id, OLD.vtxo_id, OLD.vtxo_txid, OLD.vtxo, OLD.expiry, OLD.exit_delta, OLD.policy_type, OLD.policy,
		OLD.server_pubkey, OLD.amount, OLD.anchor_point,
		OLD.oor_spent_txid, OLD.spent_in_round, OLD.offboarded_in,
		OLD.lightning_htlc_subscription_id, OLD.banned_until_height,
		OLD.spend_state,
		OLD.frontier_at, OLD.confirmed_height, OLD.onchain_spent_height, OLD.onchain_spent_txid,
		OLD.onchain_dead_by_txid, OLD.onchain_spent_kind::TEXT,
		OLD.created_at, OLD.updated_at
	);

	IF NEW.updated_at = OLD.updated_at AND new.updated_at <> NOW() THEN
		RAISE EXCEPTION 'updated_at must be updated';
	END IF;

	IF NEW.created_at <> OLD.created_at THEN
		RAISE EXCEPTION 'created_at cannot be updated';
	END IF;

	RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- Backfill onchain_dead_by_txid and onchain_spent_kind for vtxos that
-- were already on-chain-spent before this migration. Without it,
-- pre-migration on-chain spends would be reported as still-active by
-- get_vtxo_metrics (onchain_dead_by_txid IS NULL). Trigger guard
-- requires updated_at = NOW() on every UPDATE.

-- Step 1: directly-spent rows are dead by their own spending txid,
-- regardless of kind. Mirrors the inline UPDATE in register_vtxo_spend.
UPDATE vtxo
SET onchain_dead_by_txid = onchain_spent_txid,
	updated_at = NOW()
WHERE onchain_spent_txid IS NOT NULL;

-- Step 2: tag continuation roots inline (spending txid matches the
-- vtxo's forfeit txid). Swept / Exited kinds are left NULL for the
-- watchman's resolve_pending_onchain_spent_kinds to classify from
-- bitcoind on its next tick.
UPDATE vtxo
SET onchain_spent_kind = 'continuation',
	updated_at = NOW()
WHERE onchain_spent_txid IS NOT NULL
	AND oor_spent_txid = onchain_spent_txid;

-- Step 3: cascade the dead marker to forfeit descendants of every
-- non-continuation root. Same shape as the per-level UPDATE loop in
-- register_vtxo_spend, expressed as a recursive CTE that walks
-- parent.oor_spent_txid -> child.vtxo_txid. Continuation roots are
-- skipped (their descendants are alive on the new continuation tx).
-- Depth guard mirrors CASCADE_HARD_LIMIT and prevents pathological
-- chains (or cycles in malformed data) from looping.
--
-- The frontier is tracked by txid, not by individual vtxo row, so each
-- forfeit-tx subtree is traversed exactly once even when many sibling
-- inputs share the same oor_spent_txid (a forfeit tx that consumed
-- multiple inputs). The final UPDATE expands each frontier txid to all
-- vtxos sharing that vtxo_txid.
WITH RECURSIVE dead_chain(txid, dead_by, depth) AS (
	SELECT DISTINCT root.oor_spent_txid, root.onchain_spent_txid, 1
	FROM vtxo root
	WHERE root.onchain_spent_txid IS NOT NULL
		AND root.oor_spent_txid IS NOT NULL
		AND root.oor_spent_txid IS DISTINCT FROM root.onchain_spent_txid
	UNION ALL
	SELECT DISTINCT child.oor_spent_txid, dc.dead_by, dc.depth + 1
	FROM dead_chain dc
	JOIN vtxo child ON child.vtxo_txid = dc.txid
	WHERE child.oor_spent_txid IS NOT NULL
		AND dc.depth < 1000
)
UPDATE vtxo
SET onchain_dead_by_txid = dc.dead_by,
	updated_at = NOW()
FROM dead_chain dc
WHERE vtxo.vtxo_txid = dc.txid
	AND vtxo.onchain_dead_by_txid IS NULL;
