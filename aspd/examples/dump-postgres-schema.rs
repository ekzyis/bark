//!
//! This "example" is used in dev and CI to dump posgres db schema
//! for the database to stdout.
//!

use std::{fs, process};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use aspd::database::Db;
use aspd::config::Postgres;

// I just picked a non-default port to ensure this
// process usually works.
const TMP_PORT : u16 = 9328;

#[tokio::main]
async fn main() {
	let pg_datadir = create_pg_datadir();
	// Stops the database if one is running already
	// If no database is running the command will fail
	// and we ignore the status
	let _ = stop_db(&pg_datadir).await;

	// Start a database and dump the schema to stdout
	let dump_result = create_and_dump_db(&pg_datadir).await;
	// Stop the database
	let stop_result = stop_db(&pg_datadir).await;


	// Report on the results
	if let Err(error) = dump_result {
		println!("{:?}", error);
		process::exit(1);
	}

	if let Err(error) = stop_result {
		println!("{:?}", error);
		process::exit(1)
	}

	process::exit(0);
}


fn create_pg_datadir() -> PathBuf{
	let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

	// Removes the data dir if it already exists
	let pg_datadir = root.join("postgres/pg_data");
	if pg_datadir.exists() != false {
		fs::remove_dir_all(&pg_datadir).expect("failed to remove the existing db");
	}

	fs::create_dir_all(&pg_datadir).unwrap();

	pg_datadir
}

async fn create_and_dump_db(pg_data: &PathBuf ) -> anyhow::Result<()> {
	// Create a postgres database
	let status = process::Command::new("initdb")
		.arg("-D")
		.arg(&pg_data.clone().into_os_string())
		.stdout(process::Stdio::null())
		.spawn().context("Failed to spawn initdb task")?
		.wait().context("Failed to wati for initdb task")?
		.code().unwrap_or(1);

	if status != 0 {
		bail!("Failed to call initdb");
	}

	// Start the postgres database
	let status = process::Command::new("pg_ctl")
		.arg("start")
		.arg("-D")
		.arg(pg_data.clone().into_os_string())
		.arg("-l")
		.arg("logfile")
		.arg("-o")
		.arg(format!("\"-p {TMP_PORT}\""))
		.stdout(process::Stdio::null())
		.spawn().context("Failed to spawn pg_ctl start")?
		.wait().context("Failed to wait for pg_ctl_start")?
		.code().unwrap_or(1);


	if status != 0 {
		bail!("Failed to perform pg_ctl start")
	}

	// Run all migrations on the aspd database
	aspd::database::Db::create(
		&Postgres {
			host: "localhost".into(),
			port: TMP_PORT,
			name: "postgres".into(),
			user: None,
			password: None,
		}
	).await.context("Failed to run migrations")?;



	// Dump the database
	let status = process::Command::new("pg_dump")
		.arg("postgres")
		.arg("--schema-only")
		.arg("-p")
		.arg(TMP_PORT.to_string())
		.arg("--no-owner")        // Don't include developer username in output
		.arg("--no-tablespaces") // Keeps the output shorter
		.stdout(process::Stdio::inherit())
		.spawn().context("Failed to spawn pg_dump")?
		.wait().context("Failed to wait for pg_dump")?
		.code().unwrap_or(1);

	if status != 0 {
		bail!("Failed to perform pg_dump")
	}

	Ok(())
}

async fn stop_db(pg_data: &PathBuf) -> anyhow::Result<()> {
	let status = process::Command::new("pg_ctl")
		.arg("stop")
		.arg("-D")
		.arg(pg_data.clone().into_os_string())
		.stdout(process::Stdio::null())
		.spawn().context("Failed to spawn pg_ctl stop")?
		.wait().context("Failed to wait for pg_ctl stop")?
		.code().unwrap_or(1);

	if status != 0 {
		bail!("Failed to perform pg_ctl stop")
	}

	Ok(())
}
