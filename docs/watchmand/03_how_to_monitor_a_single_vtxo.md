# Taking action: What to do if a vtxo hits the chain.

We already explained how `watchmand` looks at the chain
and ensures state is tracked correctly for each vtxo. But 
`watchmand` isn't allowed to just sit back and enjoy the show.

Each vtxo that is being monitored requires a decision.
`watchmand` should either.

- **Sweep**: Claim the funds
- **Continue**: Publish the next vtx as a safety measure
- **Wait**: Server funds are safe, we just wait. We cannot sweep (yet)

## Checkpoint

A checkpoint policy is `(cosigners) or S after expiry`.
- **Sweep**: After T
- **Continue**: Never

## Pubkey

A pubkey policy is `(A + S) or A after delta`.

(Ideal world)
- **Sweep**: Never, impossible
- **Continue**: Before `delta` if a descendant is spent in-round or in lightning

(Fastest to mainnet)
- **Sweep**: Never, impossible
- **Continue**: Before `delta`

The ideal world scenario is a bit cheaper for the server operator.
I don't think it is worth any engineering time right now.

## ServerHtlcSend

If the preimage is known
- **Sweep**: After `delta`
             Deadline at csv=2 delta or htlc_expiry
- **Continue**: Never

(Ideal world without pre-image)
**Sweep**: Not available
**Continue**: Before `2*delta` or `htlc_expiry` if an ancestor spent in round or lightning

(Fastest to mainnet)
**Sweep**: Not available
**Continue**: Before 2*delta or `htlc_expiry` if an ancestor exists

## ServerHtlcRcv

If the preimage isn't known
- **Sweep**: After `T_expiry` and `delta`
             There is a deadline at `2*delta`
- **Continue**: Not available. We only grant continuation VTXOs after the pre-image is revealed

If preimage is known (ideal world).
- **Sweep**: After `T_expiry` and `delta` if continuation is not available. There is a deadline
- **Continue**: If available and ancestors spent in round or lightning., Before `2*delta`

If preimage is known (fastest to mainnet)
- **Sweep**: After `T_expiry` and `delta` if continuation is not available. There is a deadline
- **Continue**: If available. Before `2*delta`

This one also comes with some extra trickery. 
If the client claims the VTXO by revealing the preimage.
We should ensure that we claim allo downstream VTXOs in the channel
