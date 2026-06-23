CREATE TABLE bolt12_offer (
	id                    BIGSERIAL PRIMARY KEY,
	offer_id              TEXT NOT NULL UNIQUE,
	issuer_signing_pubkey TEXT NOT NULL UNIQUE,
	mailbox_id            TEXT NOT NULL,
	created_at            TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
