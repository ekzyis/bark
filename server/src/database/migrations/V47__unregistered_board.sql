
ALTER TYPE spend_state ADD VALUE IF NOT EXISTS 'unregistered-board';

CREATE TABLE board_cosign_attempt (
	utxo         TEXT                     NOT NULL,
	funding_txid TEXT                     NOT NULL,
	created_at     TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW()
);

CREATE INDEX board_cosign_attempt_utxo_idx ON board_cosign_attempt (utxo);
CREATE INDEX board_cosign_attempt_funding_txid_idx ON board_cosign_attempt (funding_txid);
