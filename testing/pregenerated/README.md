# Pregenerated

Every integration test requires a very similar set-up.
We will always start from a `bitcoind`-node that generates
a 100 blocks.

Doing this at every test pollutes the logs and is very annoying.
The tests will just copy the bitcoind in this folder and get started.