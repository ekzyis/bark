BOLT 12 lightning receive
=========================

A bark wallet can receive lightning payments via a reusable BOLT 12 offer. The
wallet registers an offer whose onion-message blinded path terminates at the
server's CLN node; when a payer sends an `invoice_request`, the server intercepts
it, round-trips it to the owning wallet over the mailbox, the wallet builds and
signs the invoice (it owns the offer key), and the server returns it to the
payer. The resulting HTLC and its claim reuse the existing BOLT 11
lightning-receive machinery unchanged.

The architecture is **client-centric**: the wallet owns the offer signing key
and builds every invoice; the server is the network-facing endpoint, mailbox
relay, and HTLC holder. It depends on two upstream pieces beyond a stock setup:
the CLN `hold` plugin must order its onion-message hooks before CLN's offers
plugin (landed after hold v0.3.3, so currently pinned to an unreleased commit),
and the blinded paths use LDK constructors that can target a non-LDK recipient
(currently pinned to a fork until upstreamed). Both are temporary pins.


## Why offers

bark already supports BOLT 11 receive and BOLT 12 send. Offers are reusable and
don't expose a payment hash up front, so they're the better primitive for
"share once, get paid repeatedly" (tip pages, static payment codes).


## External dependency: the CLN `hold` plugin

captaind relies on three plugin capabilities:

- `OnionMessages` bidirectional stream: subscribes CLN's `onion_message_recv`
  (and `_secret`) hooks, surfaces inbound `invoice_request`s, and applies the
  `Continue`/`Resolve` captaind returns. These hooks **must be ordered before
  CLN's offers plugin** (`before: ["offers"]`): captaind's `Resolve` only
  suppresses the offers plugin's own "Unknown offer" reply if the hold hook runs
  first. This ordering landed upstream after hold v0.3.3, so the plugin is pinned
  to an unreleased commit (see `nix/dev-shell.nix`).
- `Inject(invoice)`: accepts a BOLT 12 `lni…` invoice and holds the HTLC by
  payment hash, exactly as for a BOLT 11 hold invoice.
- Lifecycle (`List` / `Track` / `Settle` / `Cancel`): keyed on payment hash,
  invoice-type-agnostic.

captaind sends the reply invoice itself via CLN's native `injectonionmessage`;
the plugin never builds or sends replies.


## Component responsibilities

| Component | Role |
|---|---|
| bark wallet | Owns the offer signing key + nonce; builds & signs invoices; claims HTLC-recv VTXOs |
| captaind (`OnionMessageMonitor`, RPCs, `InvoiceRequestManager`) | Network endpoint; intercepts `invoice_request`s; mailbox relay; holds the HTLC; correlation state |
| CLN + hold | Receives onion messages, holds the incoming HTLC, sends the onion reply |
| mailbox | Async, per-user, checkpointed server -> client delivery |


## Flow 1: offer creation

```
 bark wallet                              captaind
     |                                        |
     |  GetArkInfo                            |
     |--------------------------------------->|
     |              ArkInfo { cln_node_id }   |
     |<---------------------------------------|
     | build one-hop blinded path -> CLN node |
     | OfferBuilder::deriving_signing_pubkey  |
     |   + .path(blinded_path)                |
     | store_bolt12_offer(offer, nonce, pk) --+--> [bark DB]
     |                                        |
     |  RegisterBolt12Offer                   |
     |  { offer_id, issuer_pk, mailbox_id,    |
     |    authorization }                     |
     |--------------------------------------->|
     |                                        | verify mailbox auth
     |                                        | INSERT bolt12_offer --> [server DB]
     |              OfferInfo { offer }       |
     |<---------------------------------------|
     v                                        v
```

- The offer's blinded path terminates at the server's CLN node (so requests
  route there), but the signing key is the wallet's, derived per-offer from
  `(master ExpandedKey, nonce)`. These are separable, which is why the wallet
  builds the offer rather than CLN.
- Registration is authenticated with a `MailboxAuthorization`, so an offer can
  only be mapped to a mailbox by its owner.
- The default is get-or-create (idempotent); `--new` forces a fresh offer.


## Flow 2: external payer (the main path)

```
 Payer         CLN + hold       captaind            mailbox        bark
   |               |               |                   |             |
   | invoice_request (onion)       |                   |             |
   |-------------->|               |                   |             |
   |               | OnionMessage {invoice_request, reply_path}      |
   |               |-------------->|                   |             |
   |               |               | lookup bolt12_offer by issuer_pk|
   |               |               | store reply_path (issuer,payer) |
   |               |               | spawn 60s eviction timer        |
   |               |               | store invoice_request           |
   |               |               |------------------>|             |
   |               |   Resolve     |                   |             |
   |               |<--------------|                   |             |
   |               |               | InvoiceRequestMessage (sub)     |
   |               |               |                   |------------>|
   |               |               |                   | verify(nonce);
   |               |               |                   | build+sign invoice;
   |               |               |                   | store pending receive
   |               |               |  StartBolt12LightningReceive    |
   |               |               |   (bolt12, payer_pubkey)        |
   |               |               |<--------------------------------|
   |               |               | take_reply_path -> Onion        |
   |               |               | store htlc subscription         |
   |               | hold.Inject(bolt12)           |   |             |
   |               |<--------------|               |   |             |
   |               | injectonionmessage(invoice -> reply_path)       |
   |               |<--------------|               |   |             |
   | invoice (onion reply)         |               |   |             |
   |<--------------|               |               |   |             |
   | pay HTLC (held by plugin)     |               |   |             |
   |-------------->|               |               |   |             |
   :               :               :               :   :
   :   existing BOLT 11 claim flow: Accepted -> LnRecvPending ->     :
   :   wallet reveals preimage -> HTLC-recv VTXOs                    :
```

- captaind returns `Resolve` so CLN's offers plugin doesn't also answer; the
  invoice reply is sent by captaind via `injectonionmessage`, not through the
  hook stream.
- The round-trip is out of band; correlation lives in `InvoiceRequestManager`,
  keyed by `(issuer_pubkey, payer_pubkey)`.


## Flow 3: intra-server payer (local short-circuit, no onion)

```
 bark payer        captaind                       mailbox      bark receiver
    |                 |                               |              |
    | FetchBolt12Invoice(offer, amount)               |              |
    |---------------->|                               |              |
    |                 | offer is local ->             |              |
    |                 |   fetch_bolt12_invoice_local  |              |
    |                 | build invoice_request         |              |
    |                 | store reply_path (Local oneshot)             |
    |                 | store invoice_request         |              |
    |                 |------------------------------>|              |
    |                 | await oneshot (timeout 60s)   |              |
    |                 |                  InvoiceRequestMessage (sub)  |
    |                 |                               |------------->|
    |                 |                               | build+sign invoice
    |                 |  StartBolt12LightningReceive(bolt12, payer)  |
    |                 |<---------------------------------------------|
    |                 | take_reply_path -> Local(tx)  |              |
    |                 | store htlc subscription       |              |
    |                 | tx.send(invoice)  (unblocks await)           |
    |   invoice       |                               |              |
    |<----------------|                               |              |
    :     intra-ark payment matches subscription;     :              :
    :     receiver claims (preimage) -> VTXOs          :             :
```

The only difference from flow 2 is the reply mechanism: `InvoiceReplyPath::Local`
(a oneshot channel) instead of `Onion` (relayed back over the network via CLN).
The subscription is stored before `tx.send` so the intra-ark payment finds it.
No onion messaging is involved.


## Flow 4: claim (reused from BOLT 11)

Once the HTLC is held (external) or matched (local), nothing is BOLT 12-specific:
the subscription goes `Accepted` -> an `LnRecvPendingPayment` mailbox
notification -> the wallet's existing claim path reveals the preimage ->
HTLC-recv VTXOs. BOLT 12 plugs in via (a) the wallet pre-storing the
`LightningReceive` row (preimage keyed by payment hash), and (b) the server
storing the subscription with `invoice` generalized to the `Invoice` enum.


## Data model

Server (postgres):

- `bolt12_offer (offer_id, issuer_signing_pubkey, mailbox_id)`: the offer ->
  mailbox routing map (migration `V52`).
- `mailbox` rows of type `invoice-request` carrying the raw request bytes
  (migration `V53`).
- `lightning_htlc_subscription.invoice`: generalized `Bolt11Invoice` ->
  `Invoice` enum.

Bark (sqlite):

- `bark_bolt12_offer (offer_id, offer, nonce, signing_pubkey)`: the offer plus
  the nonce that seeds its signing key (migration `m0037`).
- `bark_lightning_receive`: the pending receive (preimage, keyed by payment
  hash); shared with BOLT 11.

In-memory (captaind):

- `InvoiceRequestManager.reply_paths: HashMap<(PublicKey, PublicKey), InvoiceReplyPath>`.


## Trust and signature model

- BOLT 12 offers are unsigned; `issuer_signing_pubkey` only declares who will
  sign invoices.
- The signing key is derived per-offer from `(master ExpandedKey, nonce)`, so
  each offer has a distinct, unlinkable issuer key.
- The invoice is signed with that same derived key (LDK's
  `respond_using_derived_keys` asserts `invoice.signing_pubkey() ==
  offer.issuer_signing_pubkey()`); the payer's trust check is exactly that
  equality plus the signature.
- The wallet must keep the nonce to both verify incoming requests and re-derive
  the signing key. Losing the `bark_bolt12_offer` row makes an offer
  unserviceable.


## CLN-compatible blinded paths

Both the offer's blinded *message* path and the invoice's blinded *payment* path
terminate at the server's CLN node, so CLN must decrypt the recipient hop. LDK's
default constructors authenticate that hop with a `ReceiveAuthKey`, encrypting it
with a swapped-AAD Poly1305 tag (an LDK-specific extension) that a standard
BOLT-4 decryptor like CLN cannot verify, so it drops the message or payment.

The paths are therefore built with the `new_for_external_recipient` constructors
on `BlindedMessagePath` and `BlindedPaymentPath`, which omit the `ReceiveAuthKey`
and fall back to standard BOLT-4 ChaCha20Poly1305 that CLN decrypts. The message
path carries no `path_id`, so CLN dispatches it to the `onion_message_recv` hook
(forwarded by the hold plugin) rather than treating it as a self-generated path.
`ark-lib`'s `one_hop_cln_compatible` wraps the message-path constructor and is
pinned by a round-trip unit test that asserts the recipient re-derives the same
`rho` over an empty payload.

These constructors are not yet in an LDK release, so `lightning` /
`lightning-invoice` are pinned to a fork (see the workspace `Cargo.toml`); the
pin is removed once they land upstream.


## CLTV / expiry

A BOLT 12 blinded payment path carries a deterministic CLTV with none of the
routing buffer CLN adds for BOLT 11. The client therefore sets the invoice's
path CLTV delta to:

```
invoice_cltv_delta = requested_min_cltv_delta + htlc_expiry_delta + drift
```

This guarantees the inbound HTLC outlives the HTLC-recv VTXO by at least the
server's settlement window, so the server's existing safety invariant holds:

```
requested_htlc_recv_expiry + htlc_expiry_delta <= inbound_htlc_expiry
```

That server-side check is deliberately not weakened (it is a security fix); the
margin is added on the invoice instead.


## Reliability

- Bounded reply paths: external entries are evicted after
  `INVOICE_REQUEST_REPLY_TIMEOUT` (60s) via a spawned timer; the local fetch uses
  `tokio::time::timeout`. This prevents unbounded growth of the in-memory map
  (offline/absent client, spammed requests) and an otherwise-infinite hang.
- Authenticated registration: an offer can only be mapped to a mailbox the
  registrant proves it controls.
- Single-process coupling: the onion hook that stores a reply path and the RPC
  handler that takes it must run in the same captaind process, the same
  assumption the existing `MailboxManager` makes. A multi-process / HA captaind
  would need the reply-path map externalized.


## Coexistence with BOLT 12 send

Receiving offers and sending to offers share the same CLN onion-message
machinery, but they do not interfere, because the hold hook only suppresses what
it recognizes:

- The hook returns `Resolve` *only* for an inbound `invoice_request` that matches
  a registered offer. Inbound `invoice` replies (which `fetch_invoice` awaits),
  `invoice_error`s, and unrecognized `invoice_request`s all return `Continue` and
  fall through to CLN's offers plugin.
- The offers plugin therefore stays fully functional, and it is what implements
  sends (`fetch_invoice`). **It must remain enabled** in production; disabling it
  would break BOLT 12 sends.
- The hook is fail-safe: if the subscriber is absent or slow, the plugin defaults
  to `Continue` after a timeout, so inbound invoice replies still reach offers.

The integration tests run with the offers plugin enabled, matching this
production configuration.


## Known limitations / follow-ups

- No explicit `invoice_error` is sent to the payer on client-offline/timeout; the
  payer's own `fetchinvoice` timeout covers it, and the onion monitor has no
  onion-send capability.
- The wallet master key is reused as the LDK `ExpandedKey`; it works and keeps
  the per-offer derivation unlinkable, but is worth revisiting.
- Two temporary upstream pins to remove once released: `lightning` /
  `lightning-invoice` on a fork (for the `new_for_external_recipient`
  constructors), and the `hold` plugin on an unreleased commit (for the
  onion-hook ordering).
