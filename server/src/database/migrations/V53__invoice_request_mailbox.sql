ALTER TYPE mailbox_type ADD VALUE 'invoice-request';

ALTER TABLE mailbox ADD COLUMN invoice_request BYTEA;

