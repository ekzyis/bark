
# The watchman follows the virtual transaction tree

A key observation is that each vtxo is rooted
into a single funding transaction. This funding
transaction is the root of a tree of virtual
transactions and their corresponding outputs (vtxos).

I'll describe each vtxo using the bitcoin outpoint notation
which corresponds to `<txid>:<vout>`.

This example uses a round with 4 participants. Initially,
only the `funding_tx` is anchored ⚓ in the chain and
we will only monitor 👀  the `funding_tx_0`-output.

⚓ funding_tx:0 👀 ----> vtx_a:0 ----> vtx_b:0
                         vtx_a:1 ----> vtx_c:0
                         vtx_a:2 ----> vtx_d:0
                         vtx_a:3 ----> vtx_e:0

`watchmand` will monitor the `funding_tx:0` and will
see that it is spent onchain by `vtx_a:0`. This is called
 a continuation ▶️. We can stop monitoring `funding_tx:0`
 and and start monitoring all outputs of `vtx_a` instead. 
 This bring us to the following situation.

⚓ funding_tx:0 ▶️----> ⚓ vtx_a:0 👀----> vtx_b:0
                        ⚓ vtx_a:1 👀----> vtx_c:0
                        ⚓ vtx_a:2 👀----> vtx_d:0
                        ⚓ vtx_a:3 👀----> vtx_e:0

The next block we see a new update. The transaction
`vtx_a:1` is spent by `vtx_c`. We will mark the continuation
and start monitoring `vtx_c`.

⚓ funding_tx:0 ▶️----> ⚓ vtx_a:0 👀---->   vtx_b:0
                        ⚓ vtx_a:1 ▶️----> ⚓ vtx_c:0 👀
                        ⚓ vtx_a:2 👀---->   vtx_d:0
                        ⚓ vtx_a:3 👀---->   vtx_e:0

It appears the owner of `vtx_c:0` decided to perform
a unilateral exit 🏃. We can stop monitoring the output
and mark it as exited instead 🏃.

```
⚓ funding_tx:0 ▶️----> ⚓ vtx_a:0 👀---->   vtx_b:0
                        ⚓ vtx_a:1 ▶️----> ⚓ vtx_c:0 🏃
                        ⚓ vtx_a:2 👀---->   vtx_d:0
                        ⚓ vtx_a:3 👀---->   vtx_e:0
```

We keep watching our vtxos until expiry. After
expiry, `watchmand` will be able to sweep the funds.
Once the sweep transaction hits the chain we will
stop watching these vtxos and mark them as swept 🧹.

```
⚓ funding_tx:0 ▶️----> ⚓ vtx_a:0 🧹---->   vtx_b:0
                        ⚓ vtx_a:1 ▶️----> ⚓ vtx_c:0 🏃
                        ⚓ vtx_a:2 🧹---->   vtx_d:0
                        ⚓ vtx_a:3 🧹---->   vtx_e:0
```

At this point the process is completed for this funding transaction.
But `watchmand` will not rest, it still has many other transactions
to watch.

## We already have a simple report

How do we know the sweeper didn't leave any coins behind?

Each vtxo is sourced by a single `funding_tx` and we already
have the amount. We know the full value of that `funding_tx`
and we should ensure that total swept 🧹 + total exited 🏃 + total monitored 👀
is exactly equal to that amount.




















