use std::path::PathBuf;

use bitcoin::{FeeRate, Network};

use ark_testing::constants::env::BITCOIND_SNAPSHOT_DIR;
use ark_testing::{Bitcoind, BitcoindConfig};

fn is_snapshot_valid(snapshot_dir: &PathBuf) -> bool {
	let version_file = snapshot_dir.join("version");
	if !version_file.exists() {
		return false;
	}
	let stored = std::fs::read_to_string(&version_file).unwrap_or_default();
	stored == Bitcoind::version()
}

#[tokio::main]
async fn main() {
	let snapshot_dir = PathBuf::from(
		std::env::var(BITCOIND_SNAPSHOT_DIR)
			.expect("BITCOIND_SNAPSHOT_DIR must be set"),
	);

	// Check if snapshot is already valid
	if is_snapshot_valid(&snapshot_dir) {
		println!("Snapshot already valid, skipping generation");
		return;
	}

	println!("Generating bitcoind snapshot in {}", snapshot_dir.display());

	// Clean any stale snapshot
	if snapshot_dir.exists() {
		std::fs::remove_dir_all(&snapshot_dir).unwrap();
	}

	// Generate snapshot using the same code as tests
	let mut bitcoind = Bitcoind::new(
		"snapshot".to_string(),
		BitcoindConfig {
			datadir: snapshot_dir.clone(),
			wallet: true,
			txindex: true,
			network: Network::Regtest,
			fallback_fee: FeeRate::from_sat_per_vb(1).unwrap(),
			relay_fee: None,
			snapshot_dir: None,
		},
		None,
	);
	bitcoind.start().await.unwrap();
	bitcoind.create_wallet("central").await;
	bitcoind.prepare_funds().await;
	bitcoind.stop().await.unwrap();

	// Write version marker
	std::fs::write(snapshot_dir.join("version"), Bitcoind::version()).unwrap();

	println!("Snapshot generated successfully");
}
