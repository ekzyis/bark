--
-- Add denormalized fields to vtxo table for easier querying
--
-- These fields are extracted from the serialized vtxo BYTEA blob to enable:
-- - Efficient querying/filtering by amount, policy type, and exit delta
-- - Database-level constraints and indexing
-- - Reduced need to deserialize full VTXO for common queries
--
-- Columns are nullable. Existing rows will have NULL values.
-- New inserts will populate these fields automatically.

ALTER TABLE vtxo ADD COLUMN amount BIGINT;
ALTER TABLE vtxo ADD COLUMN policy_type TEXT;
ALTER TABLE vtxo ADD COLUMN exit_delta INTEGER;

-- Add indexes for common queries
CREATE INDEX vtxo_amount_idx ON vtxo(amount);
CREATE INDEX vtxo_policy_type_idx ON vtxo(policy_type);
CREATE INDEX vtxo_exit_delta_idx ON vtxo(exit_delta);

-- Also update vtxo_history table to maintain consistency
ALTER TABLE vtxo_history ADD COLUMN amount BIGINT;
ALTER TABLE vtxo_history ADD COLUMN policy_type TEXT;
ALTER TABLE vtxo_history ADD COLUMN exit_delta INTEGER;
