-- The channels subsystem: an embedded Lightning node whose channels are
-- funded inside VTXO exit chains (ARK #8).

-- Full channel-monitor blobs, keyed by LDK's MonitorName. Soft-deleted on
-- archive: the monitors are the justice state, so a hard delete is never
-- correct while any dispute path could still need them. The blob is LDK's
-- own ChannelMonitor encoding — reading old encodings across upgrades is
-- upstream LDK's compatibility contract, which is what makes this binary
-- dump acceptable.
CREATE TABLE ldk_channel_monitor (
    id           BIGSERIAL PRIMARY KEY,
    monitor_name TEXT NOT NULL UNIQUE,
    monitor      BYTEA NOT NULL,
    archived_at  TIMESTAMPTZ,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- The singleton serialized ChannelManager. A synthetic id would suggest
-- multiple rows; the CHECK pins the singleton instead (deliberate
-- deviation from the synthetic-key guideline). Written asynchronously by
-- the node's event driver; the monitors above are the durability floor
-- (monitors may be newer than the manager, which is the crash shape LDK
-- reload supports). The blob is LDK's own encoding, as above.
CREATE TABLE ldk_channel_manager (
    id         INTEGER PRIMARY KEY DEFAULT 0 CHECK (id = 0),
    manager    BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Per-channel Ark state: the durable open state machine, the canonical
-- funding output's ingredients (funding_satoshis arrives with the open
-- request, the redeem script with LDK's funding event -- neither carries
-- both), the pinned timing parameters (fixed at admission, never re-read
-- from live config), the registration-release markers, and the terminal
-- transition.
--
-- Rows are born at open acceptance under the temporary channel id and
-- rekeyed to the final channel id when LDK assigns it; a row's Ark fields
-- fill in as its state advances, and the CHECK pins that no row can claim
-- an advanced state without them.
CREATE TABLE channel_state (
    id                         BIGSERIAL PRIMARY KEY,
    channel_id                 TEXT NOT NULL UNIQUE,
    temporary_channel_id       TEXT,
    counterparty               TEXT NOT NULL,
    funding_satoshis           BIGINT NOT NULL,
    funding_redeem_script      TEXT,
    funding_txid               TEXT,
    funding_vout               INTEGER,
    final_channel_type         TEXT,
    pinned_exit_delta          INTEGER,
    pinned_max_vtxo_exit_depth INTEGER,
    backing_vtxo               TEXT,
    open_state                 TEXT NOT NULL CHECK (
        open_state IN (
            'opening', 'awaiting_upgrade', 'reaping', 'cosigned', 'registered', 'terminal'
        )
    ),
    backing_registered_at      TIMESTAMPTZ,
    confirmation_fed_at        TIMESTAMPTZ,
    terminal_at                TIMESTAMPTZ,
    created_at                 TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at                 TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT channel_state_pins_present CHECK (
        open_state IN ('opening', 'awaiting_upgrade', 'reaping')
        OR (
            pinned_exit_delta IS NOT NULL
            AND pinned_max_vtxo_exit_depth IS NOT NULL
            AND backing_vtxo IS NOT NULL
        )
    )
);

-- One backing output funds at most one channel, ever. Admission's row-level
-- checks only compare a channel against ITS OWN recorded backing; this is
-- the cross-channel half of the invariant, and the by-backing lookups
-- (registration, release) rely on it returning at most one row.
CREATE UNIQUE INDEX channel_state_backing_vtxo_ux
    ON channel_state (backing_vtxo) WHERE backing_vtxo IS NOT NULL;

-- Synthetic SCID allocation: a virtual funding has no chain position, so
-- the node synthesizes one from the funding anchor's real height and a
-- bridge-txid-derived transaction index, persisted BEFORE it is ever fed
-- to the node. The index band starts at 2500 because LDK's own SCID
-- aliases are drawn from 0..2500; both height and index are bounded by
-- the SCID wire encoding (24 bits each). The funding vout is fixed at 0,
-- so (height, tx_index) is the full-SCID uniqueness key.
CREATE TABLE channel_scid (
    id             BIGSERIAL PRIMARY KEY,
    channel_id     TEXT NOT NULL UNIQUE,
    anchor_hash    TEXT NOT NULL,
    height         INTEGER NOT NULL CHECK (height >= 0 AND height <= 16777215),
    tx_index       INTEGER NOT NULL CHECK (tx_index >= 2500 AND tx_index <= 16777215),
    collision_bump INTEGER NOT NULL DEFAULT 0 CHECK (collision_bump >= 0),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (height, tx_index)
);

-- The parent-exit watch: an upgrade leaves the funding input VTXO's own
-- delayed exit leaf alive in its old chain, so the server retains the
-- registered transfer transaction(s) that spend that input undelayed and
-- watches for any prefix of the input's exit chain confirming. Written at
-- cosign, ARMED only when registration commits (an unregistered upgrade
-- never operated, so an unarmed watch resolves instead of responding).
-- A resolution is only a resolution with its full chain evidence — the
-- reason, the confirmed spending transaction, and where it confirmed — so
-- a reorg past that block can identify and reopen it. Only the upgrade
-- kind exists here; the close flow adds its own.
CREATE TABLE channel_parent_watch (
    id                BIGSERIAL PRIMARY KEY,
    input_vtxo_id     TEXT NOT NULL UNIQUE,
    channel_id        TEXT NOT NULL,
    kind              TEXT NOT NULL CHECK (kind IN ('upgrade')),
    response_txids    TEXT[] NOT NULL CHECK (cardinality(response_txids) >= 1),
    armed_at          TIMESTAMPTZ,
    resolution_reason TEXT CHECK (
        resolution_reason IN ('responded', 'input_final_confirmed', 'ancestor_swept')
    ),
    spending_txid     TEXT,
    block_hash        TEXT,
    block_height      INTEGER,
    resolved_at       TIMESTAMPTZ,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT channel_parent_watch_resolution_complete CHECK (
        (
            resolved_at IS NULL
            AND resolution_reason IS NULL
            AND spending_txid IS NULL
            AND block_hash IS NULL
            AND block_height IS NULL
        ) OR (
            resolved_at IS NOT NULL
            AND resolution_reason IS NOT NULL
            AND spending_txid IS NOT NULL
            AND block_hash IS NOT NULL
            AND block_height IS NOT NULL
        )
    )
);

-- UNIQUE: a channel has exactly one parent-exit watch (its one upgrade
-- input), so an unresolved second row for the same channel is a bug the
-- database refuses, and the per-channel unresolved lookup is total.
CREATE UNIQUE INDEX channel_parent_watch_unresolved_ix
    ON channel_parent_watch (channel_id) WHERE resolved_at IS NULL;
