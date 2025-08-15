
use std::str::FromStr;
use std::time::Duration;

use ark::tree::signed;
use bitcoin::{absolute, transaction, Amount, OutPoint, Transaction};
use bitcoin::hex::FromHex;
use bitcoin::secp256k1::Keypair;

use ark::{tree::signed::builder::SignedTreeBuilder, VtxoPolicy, VtxoRequest};

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};


fn cosign_builder(server_key: &Keypair, n: u64) -> SignedTreeBuilder<signed::builder::state::ServerCanCosign> {
	let expiry = 100_000;
	let exit_delta = 24;

	let vtxo_pubkey = "035e160cd261ac8ffcd2866a5aab2116bc90fbefdb1d739531e121eee612583802".parse().unwrap();
	let policy = VtxoPolicy::new_pubkey(vtxo_pubkey);
	let vtxos = (1..=n).map(|i| VtxoRequest {
		amount: Amount::from_sat(1000 * i),
		policy: policy.clone(),
	}).collect::<Vec<_>>();

	let user_cosign_key = Keypair::from_str("5255d132d6ec7d4fc2a41c8f0018bb14343489ddd0344025cc60c7aa2b3fda6a").unwrap();
	let user_cosign_pubkey = user_cosign_key.public_key();
	let server_pubkey = server_key.public_key();
	let secret = <[u8; 32]>::from_hex("2da7161bb34b958d8f900b36cf6e4f1bbf9304915631bd4e98d68e99455304c5").unwrap();

	let builder = SignedTreeBuilder::new(
		vtxos.iter().cloned(), user_cosign_pubkey, expiry, server_pubkey, exit_delta, secret,
	);

	let funding_tx = Transaction {
		version: transaction::Version::TWO,
		lock_time: absolute::LockTime::ZERO,
		input: vec![],
		output: vec![builder.funding_txout()],
	};
	let utxo = OutPoint::new(funding_tx.compute_txid(), 0);
	let builder = builder.set_utxo(utxo).generate_user_nonces(&user_cosign_key);
	let user_pub_nonces = builder.user_pub_nonces().to_vec();

	SignedTreeBuilder::new_for_cosign(
		vtxos.iter().cloned(), user_cosign_pubkey, expiry, server_pubkey, exit_delta, secret,
		utxo, user_pub_nonces,
	)
}

pub fn custom_signed_tree(c: &mut Criterion) {
	let server_key = Keypair::from_str("1fb316e653eec61de11c6b794636d230379509389215df1ceb520b65313e5426").unwrap();

	let mut group = c.benchmark_group(
		match cfg!(feature = "rayon") {
			true => "custom_signed_tree_rayon",
			false => "custom_signed_tree_norayon",
		}
	);

	group.sample_size(30);
	group.warm_up_time(Duration::from_secs(10));

	for n in [100, 1_000, 5_000, 10_000, 20_000] {
		let builder = cosign_builder(&server_key, n);

		group.throughput(Throughput::Elements(n));
		group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, &_n| {
			b.iter(|| {
				debug_assert!(false);
				builder.server_cosign(&server_key);
			})
		});
	}
	group.finish();
}

criterion_group!(benches, custom_signed_tree);
criterion_main!(benches);
