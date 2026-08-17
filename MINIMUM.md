# Payjoin boards in bark — the absolute minimum

Branch `payjoin-board-primitive`, cut from `server-0.6.1` (`8134aed9`).

**Headline: bark 0.6.1 is already 90% of the way there, and the remaining change is
five edits in two files. No server change, no protocol change, no database migration.**

## Why this is smaller than it looks

The payjoin-board work that exists today lives in `shepherd` (a bark **0.2.5** fork) as
`Wallet::cosign_and_store_board`. Porting that wholesale across four minor versions looks
daunting — but most of what it added has since been upstreamed under different names, and
the rest of the machinery turns out to be payjoin-tolerant already.

Already in 0.6.1, unprompted:

| Need | Status in 0.6.1 |
|---|---|
| Get the board funding address without building the tx | ✅ `Wallet::board_funding_address()` (`bark/src/board.rs:150`) |
| Cosign a board from a PSBT the wallet did not build | ✅ `Wallet::board_tx()` takes a `Psbt` (`:178`) |
| Fee accounting from a foreign PSBT | ✅ uses `Psbt::fee()`, which needs the input data a raw tx lacks |
| Tolerate a funding tx someone else already broadcast | ✅ `run_broadcast` skips the broadcast on a mempool/confirmed hit (`actions/board.rs:150-158`) |
| Wait for confirmations, register, salvage via exit near expiry | ✅ `Progress::Confirming` (`actions/board.rs:73`) |

`board_funding_address`'s own doc comment already describes the split flow: *"The caller can
use this address to build a funding transaction, then pass it to `Wallet::board_tx`."*

So the question is not "how do we add payjoin boarding" but "what stops the existing
boarding path from accepting a payjoin proposal".

## What actually stops it

Two things, and only two.

**1. The board output is assumed to sit at vout 0.**

```rust
// bark/src/board.rs:193
let board_output = board_psbt.unsigned_tx.output.get(BOARD_FUNDING_TX_VTXO_VOUT as usize)
	.context("PSBT does not have output at board funding vout index")?;
```

A payjoin proposal is built by the **sender**, carries their change, and may reorder outputs
for privacy. The board output lands wherever it lands.

**2. `board_tx` finalises and broadcasts.**

```rust
let tx = board_psbt.extract_tx()?;              // requires a fully-signed PSBT
...
progress: Progress::Broadcasting { signed_vtxo } // then broadcasts
```

In BIP-77 payjoin the boarding party is the *receiver*: it adds inputs, signs only its own,
and hands the proposal back. **The sender** re-signs and broadcasts. So the receiver never
holds a finalised PSBT, and must not be the one to broadcast.

## The minimum change set — 5 edits, 2 files

### `bark/src/board.rs`

1. **Locate the board output by script-pubkey**, not by index. The `BoardBuilder` already
   exposes `funding_script_pubkey()`, so this is a `position()` lookup, and it makes
   `board_tx` strictly more permissive without changing its behaviour for wallet-built
   funding txs (where the output is at 0 anyway).

2. **Add `Wallet::cosign_and_store_board(psbt, user_keypair, expiry_height)`** — everything
   `board_tx` does *except* `extract_tx()` and the broadcast: request the cosign, verify it,
   build the VTXO, record the movement, store the VTXO locked, and write the action
   checkpoint straight to `Progress::Confirming`.

3. **Refactor `board_tx` to call it, then broadcast.** Exactly the shape shepherd used, so
   there is one cosign implementation rather than two.

### `bark/src/actions/board.rs`

4. **Add `#[serde(default)] pub externally_funded: bool` to `Board`.** `serde(default)` means
   every checkpoint already on disk deserialises as `false` — **no migration**.

5. **Guard the two broadcast sites on `!externally_funded`:**
   - `run_broadcast` → `bark/src/actions/board.rs:159`
   - the double-spend re-broadcast probe → `:356`

   For an externally-funded board these become watch-only. Everything else in `Confirming`
   — confirmation counting, `register_board`, near-expiry exit salvage — is already correct,
   because it keys off `tx_status(txid)` and never touches the funding vout.

That is the whole diff. Nothing in `lib/` changes: the `BOARD_FUNDING_TX_VTXO_VOUT` uses
there (`lib/src/board.rs:421`, `:567`) are about the **VTXO's own** exit outpoint, not the
funding transaction's layout.

## What stays outside bark

Deliberately, so the surface bark takes on is one method:

- **The payjoin protocol itself** — BIP-77 v2, the directory/relay, OHTTP. Lives in
  `rust-payjoin`. bark never speaks payjoin.
- **The cashu mint side** — deposit accounting, splitter, visibility ledger. Lives in the
  processor.
- **The receiver loop** that glues them (`board_funding_address` → payjoin proposal →
  `cosign_and_store_board`). Already proven standalone in `bark-payjoin-board`, a crate with
  **zero cashu dependencies**.

bark's contribution is one primitive: *cosign a board against a funding transaction I did
not build and will not broadcast.*

## Ordering constraint worth stating

The cosign must happen against the **final** proposal. `BoardCosignRequest` in 0.6.1 carries
`funding_tx` (0.2.5 did not), and the txid changes when the receiver adds inputs — so
`cosign_and_store_board` is called once outputs and inputs are fixed, before the sender's
final signatures. That is fine: with segwit the txid is determined by then. It is also the
only real sequencing rule in the whole flow, and getting it wrong produces a board against a
txid that never confirms.

The server receives the **unsigned** funding tx, so it cannot broadcast it either — no
server-side change is implied.

## Verifying it

`testing/tests/bark/payjoin_board.rs` on this branch. The tests deliberately mirror
`testing/tests/bark/board.rs`, which already exercises externally-built PSBTs in
`board_tx_rejects_wrong_funding_address` — so this is an extension of an existing pattern,
not a new test harness.

```sh
cargo test -p ark-testing --test bark payjoin_board
```

Coverage, mapped to the risks above:

| Test | What it pins |
|---|---|
| `payjoin_board_output_at_nonzero_vout` | the vout assumption is gone |
| `payjoin_board_does_not_broadcast` | bark leaves the tx alone; it is still absent from the mempool afterwards |
| `payjoin_board_confirms_when_sender_broadcasts` | the external broadcast is picked up and the board registers |
| `payjoin_board_with_receiver_contributed_input` | a 2-input tx (the amount-obscuring shape) boards |
| `payjoin_board_rejects_below_minimum` | `min_board_amount` still enforced — this is the floor that caused the "cosign hangs" in the cashu demo |
| `payjoin_board_never_rebroadcasts_unsigned_tx` | the `externally_funded` guard holds |
| `board_tx_still_broadcasts` | the refactor did not regress the normal path |

## Status

**Implemented and passing.** The five edits are on this branch (commit `bark: cosign a
board without owning its broadcast`), the workspace compiles clean, and all seven tests pass
against regtest with a real captaind:

```
Summary [14.671s] 7 tests run: 7 passed, 438 skipped
```

The existing `board` suite also passes, so `board_tx` is unregressed.

**One local gotcha worth writing down.** Running the whole `board` filter on macOS produces
four failures that look alarming and are not real: `kern.sysv.shmmni` is **32** system-wide,
each test boots its own postgres, and the segments are not released until the run ends. So
the last few tests in any long run fail with

```
FATAL: could not create shared memory segment: No space left on device
```

— including tests that have nothing to do with this change (`vtxos::bark_balance_shows_pending_board_sats_until_deeply_confirmed`
is the usual casualty). Run them in isolation and they pass. Clear stale segments with
`ipcs -m` + `ipcrm -m <id>` between runs, or raise `kern.sysv.shmmni`. Nothing about this is
CI-relevant; it is a macOS default.

**Still open:** whether captaind validates `BoardCosignRequest.funding_tx` in a way that
would reject a transaction with foreign inputs. Nothing client-side suggests it does, and it
receives the *unsigned* transaction so it cannot broadcast it either — but this wants a
maintainer's confirmation, not my inference.
