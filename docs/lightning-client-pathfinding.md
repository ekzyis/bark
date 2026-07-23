# Client-Side Lightning Pathfinding for Bark

Normally a bark Lightning send is delegated end-to-end to the Ark server's CLN
node: the client hands over the full invoice and the server parses it, finds a
route, and pays. The server therefore learns the destination, amount, and route.

Client-side pathfinding lets the wallet instead **compute its own route** (LDK
pathfinding over an RGS-synced network graph), build the Sphinx onion itself, and
hand the finished onion to the server's gateway to emit. The client does the
pathfinding; the gateway only routes the resulting onion into Lightning and
learns as little about the payment as possible.

This document specifies both sides of the protocol. This repository currently
implements the gateway (server) side; statements about the wallet describe the
client contract that the follow-up client implementation targets.

## How it works

The client has no Lightning channels (its "channel" to the gateway is the Ark
HTLC VTXO, not an LN channel), so it can't be a wire-level onion origin. Instead
it acts as a **virtual origin**: it runs `find_route` with the *gateway's* node
as the source and builds the onion *as if the gateway were the origin*, then
ships the opaque onion to the gateway via
`InitiateClientPathfoundLightningPayment`. The gateway emits it with CLN
`SendOnion` (`first_hop = {peer_id, amount_msat, delay}` plus the onion) and
cannot read the route or destination.

This is a separate RPC from `InitiateLightningPayment` rather than an extra field
on it: the two carry disjoint data (an invoice and an amount versus finished
onions) and share almost no validation, so keeping them apart avoids a request
whose meaning depends on which fields were left empty.

The client needs two things:

1. **The public network graph**, obtained via Rapid Gossip Sync (RGS): compact
   HTTP snapshots/deltas of topology and fee/CLTV/HTLC policy, small enough to be
   viable on mobile. The synced graph is persisted across restarts.
2. **The gateway's node id**, published by a `GetGatewayRoutingInfo` RPC, used as
   the pathfinding source node.

The onion is built before the HTLC VTXOs are cosigned, so the collateral can be
sized to the onion's first-hop total (payment + routing fees).

## What the server learns

Because the gateway funds a real HTLC into Lightning, it irreducibly learns:

- the **payment hash** (from the cosign step; the HTLC VTXO is hash-locked to it),
- the **first-hop amount** it fronts, and
- the **first-hop peer and CLTV** for the HTLC it emits.

It no longer learns the invoice, destination node, full route, payment secret,
description, or the invoice amount. The onion carries all of that, and
`SendOnion` is called **without** `shared_secrets`, so CLN cannot decode
failure onions. In v1 the client cannot decode them either: the onion session
key is discarded after building, so a returned error is readable by no one.
That is deliberate for the fail-then-revoke model; retaining the session key
for failure decode comes with the smart-retry work (see future work).

This is much more private but not trustless-private: the gateway still holds the
same-hashed HTLC VTXOs, so it can correlate the Ark and Lightning sides via the
payment hash. Breaking that correlation would need point-based (PTLC) contracts,
which is a protocol-level change and out of scope. Privacy also degrades with few
gateway channels, where the first hop and amount become strong correlators.

## Server-side opt-in

`allow_client_ln_pathfinding` (server config, default off) is the operator's
on/off switch for the whole feature. When off the server refuses
`InitiateClientPathfoundLightningPayment` and `GetGatewayRoutingInfo` with
`FailedPrecondition`, so clients fall back to server-side routing.

This is the one gate a client cannot decide for itself: the relayed onion is
opaque to the gateway and rides the operator's own liquidity, so consent belongs
server-side. The server publishes its setting as `accepts_client_ln_pathfinding`
in `ArkInfo`, so a client can tell whether the path is open before it builds an
onion rather than learning it from a refused payment.

There is deliberately no client-sent opt-in signal beyond calling the
client-pathfound RPC. Submitting a finished onion is itself unambiguous intent,
and a self-asserted header would gate nothing: it carries no credential, so it
stops no client that wants the path and only trips up clients that want it and
forgot to ask.

## v1 scope and limitations

v1 is deliberately single-path and single-attempt:

- **No failure decode or re-route.** On failure the send goes straight to HTLC
  revocation. A client that misroutes or overpays only hurts itself: no preimage
  means the HTLCs revoke and the server loses nothing.
- **Routes off the public graph with the gateway as source** (`first_hops = None`),
  so v1 needs only the gateway's node id, not its channel set. The trade-off is
  that v1 is blind to the gateway's real channel balances, so single-shot routing
  fails more often, which is acceptable under the fail-then-revoke model.
- **Single part, no MPP.** Multi-part sends are rejected until MPP is wired.
- **Fee base differs from the server-routed path.** The Ark service fee is derived
  from the fronted first-hop total (payment + LN routing fee) rather than the
  invoice amount, so the same invoice costs slightly more in Ark fee when
  pathfound client-side. Client and server compute the same base, so the
  collateral check stays self-consistent.

CLTV handling: the onion carries an absolute first-hop CLTV, while CLN's
`SendonionFirstHop.delay` is relative to CLN's tip, so the server converts at send
time. The gateway also requires the first hop to leave a settlement margin below
the HTLC-VTXO expiry. Residual server↔CLN tip skew remains a known concern.

## Future work

- **Griefing mitigation.** Handing route choice to clients lets a malicious client
  route into dead ends to tie up the gateway's outbound liquidity for the CLTV
  window (no theft, just griefing). This needs explicit caps (concurrent
  in-flight, per-payment first-hop amount, short retry window, reputation).
- **Smart retry + scoring.** Adds the failure → decode → re-score → re-route loop.
  Gated on an LDK gap: the onion-failure decode API is not public on stock LDK, so
  this needs an upstream LDK change (or a patched fork) before the client can
  decode returned error onions.
- **Client-side MPP** (spreads the few-channels fingerprint) and richer gateway
  liquidity disclosure for better first-hop selection; both build on the retry
  machinery.
