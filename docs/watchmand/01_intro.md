# Designing watchmand

`watchmand` is the process which looks at the chain
and sweeps funds. Its main task is to ensure that
no coin is left behind.

`watchmand` can also report. It can report
how much coins should be swept, how much did it sweep
and why some coins are left behind.

It is a fundamental part of an Ark server. Each time
the server hosts a round it will create a funding
transaction using their own bitcoin. After expiry,
`watchmand` should claim the money back.

In most cases, this process is very straight-forward.
For each round, we have to sweep a single output
which follows the `A + S or S after expiry`-policy.

A first - although small- challenge is that not
every vtxo originates from a round. Some vtxos
are created during a board or originate from
the vtxo pool.

The second challenge is that users might exit.
If this happens, the sweeper must be able to track
all these outputs and understand perfectly
how and when they should be swept.

