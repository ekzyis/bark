-- Drop the preimage column from the history table.
-- Preimages were already migrated to htlc_settlement in V42.
ALTER TABLE lightning_invoice_history DROP COLUMN preimage;
