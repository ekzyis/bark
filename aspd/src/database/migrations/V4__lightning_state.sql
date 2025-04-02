

CREATE TABLE lightning_state(
    lighting_node_pubkey BYTEA NOT NULL PRIMARY KEY,
    payment_created_index NUMERIC NOT NULL,
    payment_updated_index NUMERIC NOT NULL
);
