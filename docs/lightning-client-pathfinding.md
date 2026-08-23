# Client-side Lightning pathfinding for Bark

A normal Bark Lightning send is delegated end to end to the Ark server's CLN
node. The client hands over the full invoice, and the server parses it, finds a
route, and pays. The server therefore learns the destination, the amount and the
route.

Client-side pathfinding lets the wallet compute its own route instead: LDK
pathfinding over a network graph synced with Rapid Gossip Sync (RGS). The wallet
builds the Sphinx onion itself and hands the finished onion to the server's
gateway. The client does the pathfinding, and the gateway only emits the
resulting onion into Lightning. The gateway learns as little about the payment as
possible.

This document specifies both sides of the protocol. This repository currently
implements the gateway (server) side. Statements about the wallet describe the
client contract that the follow-up client implementation targets. Sections about
the wallet are marked as such, because the code cross-references this document by
section.

## The virtual origin model (client contract, not yet implemented)

The client has no Lightning channels. Its "channel" to the gateway is the Ark
HTLC VTXO, not a Lightning channel, so the client cannot be a wire-level onion
origin. It acts as a virtual origin instead: it runs `find_route` with the
gateway's node as the source and builds the onion as if the gateway were the
origin. It then sends the opaque onion to the gateway with
`InitiateClientPathfoundLightningPayment`. The gateway emits it with CLN
`SendOnion` (`first_hop = {peer_id, amount_msat, delay}` plus the onion) and
cannot read the route or the destination.

This is a separate RPC from `InitiateLightningPayment`, not an extra field on it.
The two carry disjoint data, an invoice and an amount against finished onions,
and share almost no validation. Separate RPCs avoid a request whose meaning
depends on which fields the client left empty.

The client needs two things:

1. The public network graph, from Rapid Gossip Sync (RGS). RGS serves compact
   HTTP snapshots and deltas of the topology and of the fee, CLTV and HTLC
   policy, small enough to be viable on mobile. The client keeps the synced
   graph across restarts.
2. The gateway's node id, published by the `GetGatewayRoutingInfo` RPC. The
   client uses it as the source node for pathfinding.

The client builds the onion before the HTLC VTXOs are cosigned, so it can size
the collateral to the onion's first-hop total (payment plus routing fees).

The route's CLTV budget is `htlc_send_expiry_delta - htlc_expiry_delta - 1`
blocks, which is 218 at the shipped defaults. The gateway requires
`first_hop_cltv + htlc_expiry_delta < htlc_expiry`, and cosign sets
`htlc_expiry` to about `tip + htlc_send_expiry_delta`. `ArkInfo` publishes both
deltas. The client must predict `htlc_expiry`, because it builds the onion before
cosign, but only blocks that arrive in between move it, and they move it up. A
low estimate is therefore safe.

## Data the server still sees

The gateway funds a real HTLC into Lightning, so it always learns:

- the payment hash, from the cosign step, because the HTLC VTXO is hash-locked
  to it,
- the first-hop amount it fronts, and
- the first-hop peer and CLTV of the HTLC it emits.

It no longer learns the invoice, the destination node, the full route, the
payment secret, the description, or the exact invoice amount. The onion carries
all of that, and `SendOnion` is called without `shared_secrets`, so CLN cannot
decode failure onions. In v1 the client cannot decode them either: it discards
the onion session key once the onion is built, so nobody can read a returned
error. That is a deliberate part of the fail-then-revoke model. Keeping the
session key for failure decode comes with the smart-retry work (see future work).

How much this hides depends on the route length, and short routes hide little.
Over one hop the first-hop peer is the destination and the first-hop amount is
the invoice amount. The first-hop CLTV also leaks the route length and the
destination's `min_final_cltv_expiry_delta`. Privacy degrades the same way when
the gateway has few channels, because the first hop and the amount then become
strong correlators.

The result is more private, but it is not trustless. The gateway holds the HTLC
VTXOs under the same hash, so it can correlate the Ark side and the Lightning
side through the payment hash. Breaking that correlation needs point-based
(PTLC) contracts, which is a protocol-level change and out of scope.

## Server-side opt-in

`allow_client_ln_pathfinding` (server config, default off) is the operator's
switch for the whole feature. When it is off, the server refuses
`InitiateClientPathfoundLightningPayment` and `GetGatewayRoutingInfo` with
`FailedPrecondition`, and clients fall back to server-side routing.

This is the one gate a client cannot decide for itself. The relayed onion is
opaque to the gateway and uses the operator's own liquidity, so the consent must
come from the server side. The server publishes its setting as
`accepts_client_ln_pathfinding` in `ArkInfo`, so a client can see whether the
path is open before it builds an onion, instead of learning it from a refused
payment.

There is no client-sent opt-in signal beyond the call to the client-pathfound
RPC. A finished onion is unambiguous intent on its own. A self-asserted header
would gate nothing, because it carries no credential: it stops no client that
wants the path, and only obstructs a client that wants the path and forgets to
send the header.

## v1 scope and limitations

v1 is single-path and single-attempt by design:

- There is no failure decode and no re-route. A failed send goes straight to
  HTLC revocation. A client that misroutes or overpays only hurts itself:
  without a preimage the HTLCs revoke and the server loses nothing.
- Routes come off the public graph with the gateway as the source
  (`first_hops = None`), so v1 needs only the gateway's node id, not its channel
  set. The trade-off is that v1 is blind to the gateway's real channel balances,
  so single-shot routing fails more often. That is acceptable under the
  fail-then-revoke model.
- A payment is a single part. The gateway rejects multi-part sends until MPP is
  wired up.
- Intra-Ark sends are not supported. When the destination is a receive on the
  same server, the payment settles off-CLN against the hold invoice the server
  issued. The relay cannot do that: there is no invoice to validate the sender
  against, and the reconcile loop skips self-payments, so the attempt would
  strand. The gateway rejects those payment hashes and the client must use
  `InitiateLightningPayment`. A client can predict this without asking, because
  it already knows the gateway's node id.
- The fee base differs from the server-routed path. The Ark service fee comes
  from the fronted first-hop total (payment plus Lightning routing fee) instead
  of the invoice amount, so the same invoice costs slightly more in Ark fee when
  the client pathfinds. Client and server compute the same base, so the
  collateral check stays self-consistent.

The onion carries an absolute first-hop CLTV, while CLN's
`SendonionFirstHop.delay` is relative to CLN's tip, so the server converts at
send time. The gateway also requires the first hop to leave a settlement margin
below the HTLC VTXO expiry. Residual tip skew between the server and CLN remains
a known concern.

## Future work

- Griefing mitigation. A client that chooses the route can route into dead ends
  and tie up the gateway's outbound liquidity for the CLTV window. Nothing is
  stolen, but the liquidity is blocked. Mitigation needs explicit caps: how many
  payments may be in flight at once, a per-payment first-hop amount, a short
  retry window and reputation.
- Smart retry and scoring. This adds the loop from failure to decode to
  re-scoring to a new route. It is gated on an LDK gap: the onion-failure decode
  API is not public on stock LDK, so the client needs an upstream LDK change, or
  a patched fork, before it can decode returned error onions.
- Client-side MPP, which spreads the few-channels fingerprint, and richer
  gateway liquidity disclosure for better first-hop selection. Both build on the
  retry machinery.
