CREATE TABLE migrations (
				id INTEGER PRIMARY KEY AUTOINCREMENT,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),
				value INTEGER NOT NULL
			);
CREATE TABLE sqlite_sequence(name,seq);
CREATE TABLE bark_vtxo (
				id TEXT PRIMARY KEY,
				expiry_height INTEGER,
				amount_sat INTEGER,
				raw_vtxo BLOB,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			, received_in TEXT NOT NULL REFERENCES bark_movement(id), spent_in TEXT REFERENCES bark_movement(id), locked_in_round INTEGER NULLABLE REFERENCES bark_round(seq));
CREATE TABLE bark_vtxo_state (
				id INTEGER PRIMARY KEY,
				created_at DATETIME NOT NULL DEFAULT  (strftime('%Y-%m-%d %H:%M:%f', 'now')),
				vtxo_id TEXT REFERENCES bark_vtxo(id),
				state_kind TEXT NOT NULL,
				state BLOB NOT NULL
			);
CREATE TABLE bark_ark_sync (
				id INTEGER PRIMARY KEY AUTOINCREMENT,
				sync_height INTEGER,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			);
CREATE VIEW most_recent_vtxo_state
				(id, last_updated_at, vtxo_id, state_kind, state)
			AS
			WITH most_recent AS (SELECT MAX(id) as id FROM bark_vtxo_state GROUP BY vtxo_id)
			SELECT
				most_recent.id,
				vs.created_at,
				vs.vtxo_id,
				vs.state_kind,
				vs.state
			FROM most_recent JOIN bark_vtxo_state as vs
				ON vs.id = most_recent.id
/* most_recent_vtxo_state(id,last_updated_at,vtxo_id,state_kind,state) */;
CREATE TABLE bark_config (
				id TEXT PRIMARY KEY,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),

				asp_address TEXT NOT NULL,
				esplora_address ,
				bitcoind_address ,
				bitcoind_cookiefile ,
				bitcoind_user ,
				bitcoind_pass ,
				vtxo_refresh_expiry_threshold INTEGER NOT NULL
			, fallback_fee_kwu INTEGER);
CREATE TABLE bark_properties (
				id TEXT PRIMARY KEY,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now')),

				network TEXT NOT NULL,
				fingerprint TEXT NOT NULL
			);
CREATE TABLE bark_movement (
				id INTEGER PRIMARY KEY,
				fees_sat INTEGER NOT NULL,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			, kind TEXT NOT NULL);
CREATE TABLE bark_recipient (
				id INTEGER PRIMARY KEY,
				movement REFERENCES bark_movement(id),
				recipient TEXT NOT NULL,
				amount_sat INTEGER NOT NULL
			);
CREATE VIEW movement_view AS
				SELECT
					*,
					(
						SELECT JSON_GROUP_ARRAY(JSON_OBJECT(
							'id', bark_vtxo.id,
							'amount_sat', bark_vtxo.amount_sat
						)) FROM bark_vtxo WHERE bark_vtxo.spent_in = bark_movement.id
					) AS spends,
					(
						SELECT JSON_GROUP_ARRAY(JSON_OBJECT(
							'id', bark_vtxo.id,
							'amount_sat', bark_vtxo.amount_sat
						)) FROM bark_vtxo WHERE bark_vtxo.received_in = bark_movement.id
					) AS receives,
					(
						SELECT JSON_GROUP_ARRAY(JSON_OBJECT(
							'recipient', bark_recipient.recipient,
							'amount_sat', bark_recipient.amount_sat
						)) FROM bark_recipient WHERE bark_recipient.movement = bark_movement.id
					) AS recipients
				FROM bark_movement
/* movement_view(id,fees_sat,created_at,kind,spends,receives,recipients) */;
CREATE TABLE bark_lightning_receive (
			payment_hash BLOB NOT NULL PRIMARY KEY,
			preimage BLOB NOT NULL UNIQUE,
			preimage_revealed_at TIMESTAMP,
			invoice TEXT NOT NULL,
			created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
		, round_seq INTEGER NULLABLE REFERENCES bark_round(seq));
CREATE TABLE bark_exit_states (
				vtxo_id TEXT PRIMARY KEY,
				state TEXT NOT NULL,
				history TEXT NOT NULL
			);
CREATE TABLE bark_exit_child_transactions (
				exit_id TEXT PRIMARY KEY,
				child_tx BLOB NOT NULL,
				block_hash BLOB,
				height INTEGER
			);
CREATE TABLE bark_vtxo_key (
				public_key TEXT NOT NULL PRIMARY KEY,
				idx INTEGER NOT NULL UNIQUE
			);
CREATE TABLE bark_round (
				seq INTEGER PRIMARY KEY,
				round_id TEXT UNIQUE,
				payment_requests BLOB NOT NULL,
				offboard_requests BLOB NOT NULL,
				created_at DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			);
CREATE VIEW vtxo_view
			AS SELECT
				v.id,
				v.expiry_height,
				v.amount_sat,
				v.raw_vtxo,
				v.created_at,
				v.locked_in_round,
				vs.state,
				vs.state_kind,
				vs.last_updated_at
			FROM bark_vtxo as v
			JOIN most_recent_vtxo_state as vs
				ON v.id = vs.vtxo_id
/* vtxo_view(id,expiry_height,amount_sat,raw_vtxo,created_at,locked_in_round,state,state_kind,last_updated_at) */;
CREATE TABLE bark_round_state (
				id INTEGER PRIMARY KEY,
				round_seq TEXT REFERENCES bark_round(seq),
				kind TEXT,
				content TEXT,
				created_at DATETIME NOT NULL DEFAULT  (strftime('%Y-%m-%d %H:%M:%f', 'now'))
			);
CREATE VIEW current_round_state
				(id, last_updated_at, round_seq, state_kind, state_content)
			AS
			WITH current AS (SELECT MAX(id) as id FROM bark_round_state GROUP BY round_seq)
			SELECT
				current.id,
				rs.created_at,
				rs.round_seq,
				rs.kind,
				rs.content
			FROM current JOIN bark_round_state as rs
				ON rs.id = current.id
/* current_round_state(id,last_updated_at,round_seq,state_kind,state_content) */;
CREATE VIEW round_view
			AS SELECT
				r.seq,
				r.round_id,
				r.created_at,
				(
					SELECT JSON_GROUP_ARRAY(bark_vtxo.id) FROM bark_vtxo WHERE bark_vtxo.locked_in_round = r.seq
				) AS inputs,
				r.payment_requests,
				r.offboard_requests,
				rs.id as state_id,
				rs.state_kind,
				rs.state_content,
				rs.last_updated_at
			FROM bark_round as r
			JOIN current_round_state as rs
				ON r.seq = rs.round_seq
/* round_view(seq,round_id,created_at,inputs,payment_requests,offboard_requests,state_id,state_kind,state_content,last_updated_at) */;
