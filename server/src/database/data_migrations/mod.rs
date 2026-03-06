/// Data migrations for transforming existing database content.
///
/// Unlike schema migrations (handled by Refinery SQL files in `migrations/`),
/// data migrations modify data, not schema. They may require application logic
/// and can be expensive and time-consuming to run.
///
/// In an expand-contract migration pattern, a schema migration first *expands*
/// the schema by adding new columns or tables, then a data migration backfills
/// existing rows, and finally a schema migration *contracts* by dropping the
/// old columns. Data migrations are the middle step.
///
/// Run manually via `captaind migrate run <name>`.
/// Each migration is idempotent — safe to re-run without corrupting data.

mod backfill_virtual_transaction;

use anyhow::Context;
use bitcoin_ext::rpc::BitcoinRpcClient;

use crate::database::Db;

struct DataMigration {
	name: &'static str,
	description: &'static str,
	run: for<'a> fn(&'a Db, &'a BitcoinRpcClient) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + 'a>>,
}

const MIGRATIONS: &[DataMigration] = &[
	DataMigration {
		name: "backfill-virtual-transaction",
		description: "Populate virtual_transaction table from existing VTXOs",
		run: |db, bitcoind| Box::pin(backfill_virtual_transaction::run(db, bitcoind)),
	},
];

pub fn list() {
	println!("Available data migrations:");
	for m in MIGRATIONS {
		println!("  {:<40} {}", m.name, m.description);
	}
}

pub async fn run(db: &Db, bitcoind: &BitcoinRpcClient, name: &str) -> anyhow::Result<()> {
	let migration = MIGRATIONS.iter()
		.find(|m| m.name == name)
		.with_context(|| format!("unknown data migration: {name}"))?;

	(migration.run)(db, bitcoind).await
}
