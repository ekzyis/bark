use std::fs;
use std::path::PathBuf;

use anyhow::Context;

use crate::util::tmp_path;

/// Download a URL to a temp file. Returns the path to the temp file.
pub async fn download(url: &str) -> anyhow::Result<PathBuf> {
	let tmp = tmp_path();

	eprintln!("downloading {url}...");
	let client = reqwest::Client::new();
	let bytes = client.get(url)
		.send()
		.await
		.with_context(|| format!("failed to download {url}"))?
		.error_for_status()
		.with_context(|| format!("HTTP error downloading {url}"))?
		.bytes()
		.await?;

	fs::write(&tmp, &bytes)?;
	Ok(tmp)
}
