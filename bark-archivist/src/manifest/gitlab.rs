use anyhow::{bail, Context};
use serde::Deserialize;

use crate::manifest::ManifestEntry;
use crate::util::{hex_sha256, matches_glob};

const DEFAULT_PROJECT_ID: u64 = 75519706;
const DEFAULT_API_BASE: &str = "https://gitlab.com/api/v4/projects";

pub struct Gitlab {
	pub project_id: u64,
	pub api_base: String,
}

impl Default for Gitlab {
	fn default() -> Self {
		Self {
			project_id: DEFAULT_PROJECT_ID,
			api_base: DEFAULT_API_BASE.to_string(),
		}
	}
}

#[derive(Deserialize)]
struct GitlabRelease {
	tag_name: String,
	assets: GitlabAssets,
}

#[derive(Deserialize)]
struct GitlabAssets {
	links: Vec<GitlabAssetLink>,
}

#[derive(Deserialize)]
struct GitlabAssetLink {
	name: String,
	direct_asset_url: String,
}

const KNOWN_BINARIES: &[&str] = &["bark", "barkd", "captaind", "watchmand"];
const KNOWN_ARCH_PREFIXES: &[&str] = &["linux-", "apple-", "windows-"];

/// Parsed components of a GitLab release asset filename.
///
/// For example, `bark-0.1.0-beta.8-linux-x86_64` parses to:
/// - `binary`: `bark`
/// - `version`: `0.1.0-beta.8`
/// - `arch`: `linux-x86_64`
struct ParsedAssetName<'a> {
	binary: &'a str,
	version: &'a str,
	arch: &'a str,
}

/// Parse an asset name like "bark-0.8.0-linux-x86_64" into its components.
fn parse_asset_name(name: &str) -> Option<ParsedAssetName<'_>> {
	let name = name.strip_suffix(".exe").unwrap_or(name);
	KNOWN_BINARIES.iter().find_map(|&bin| {
		let rest = name.strip_prefix(bin)?.strip_prefix('-')?;
		// Find where the arch starts by looking for a known OS prefix.
		let arch_pos = KNOWN_ARCH_PREFIXES.iter()
			.filter_map(|prefix| rest.find(prefix))
			.min()?;
		if arch_pos == 0 {
			return None;
		}
		let version = &rest[..arch_pos - 1]; // strip trailing dash
		let arch = &rest[arch_pos..];
		if version.is_empty() || arch.is_empty() {
			return None;
		}
		Some(ParsedAssetName { binary: bin, version, arch })
	})
}

impl Gitlab {
	fn releases_url(&self) -> String {
		format!("{}/{}/releases", self.api_base, self.project_id)
	}

	async fn fetch_release(&self, client: &reqwest::Client, tag: &str) -> anyhow::Result<GitlabRelease> {
		let url = format!("{}/{tag}", self.releases_url());
		client.get(&url)
			.send()
			.await
			.with_context(|| format!("failed to query GitLab release {tag}"))?
			.error_for_status()
			.with_context(|| format!("GitLab release {tag} not found"))?
			.json()
			.await
			.with_context(|| format!("failed to parse GitLab release {tag}"))
	}

	async fn list_matching_tags(&self, client: &reqwest::Client, pattern: &str) -> anyhow::Result<Vec<String>> {
		let mut tags = Vec::new();
		let mut page = 1u32;

		loop {
			let url = format!("{}?per_page=100&page={page}", self.releases_url());
			let releases: Vec<GitlabRelease> = client.get(&url)
				.send()
				.await
				.context("failed to list GitLab releases")?
				.error_for_status()
				.context("failed to list GitLab releases")?
				.json()
				.await?;

			if releases.is_empty() {
				break;
			}

			for release in &releases {
				if matches_glob(pattern, &release.tag_name) {
					tags.push(release.tag_name.clone());
				}
			}

			page += 1;
		}

		tags.sort();
		Ok(tags)
	}

	/// Build manifest entries for a single GitLab release.
	///
	/// Downloads each binary asset to compute its sha256, parses the asset
	/// filename to extract binary name, version, and architecture.
	/// Assets that don't match a known binary are skipped.
	async fn entries_for_release(
		&self,
		client: &reqwest::Client,
		release: &GitlabRelease,
	) -> anyhow::Result<Vec<ManifestEntry>> {
		let mut entries = Vec::new();

		for link in &release.assets.links {
			let Some(parsed) = parse_asset_name(&link.name) else {
				continue;
			};

			eprintln!("  hashing {} ({})...", parsed.binary, parsed.arch);
			let bytes = client.get(&link.direct_asset_url)
				.send()
				.await?
				.error_for_status()
				.with_context(|| format!("failed to download {}", link.name))?
				.bytes()
				.await?;

			entries.push(ManifestEntry {
				binary: parsed.binary.to_string(),
				name: parsed.version.to_string(),
				arch: parsed.arch.to_string(),
				sha256: hex_sha256(&bytes),
				url: Some(link.direct_asset_url.clone()),
			});
		}

		Ok(entries)
	}

	/// Build manifest entries for all GitLab releases matching a tag pattern.
	///
	/// The pattern can be an exact tag (e.g. `bark-0.8.0`) or a glob
	/// (e.g. `bark-*`, `server-0.5.*`). Lists all releases from the
	/// project and filters by the pattern, then downloads each matching
	/// release's assets to compute their sha256 hashes.
	pub async fn entries_for_tag_filter(&self, tag_pattern: &str) -> anyhow::Result<Vec<ManifestEntry>> {
		let client = reqwest::Client::new();

		let tags = self.list_matching_tags(&client, tag_pattern).await?;
		if tags.is_empty() {
			bail!("no GitLab releases matching '{tag_pattern}'");
		}

		let mut entries = Vec::new();
		for tag in &tags {
			eprintln!("processing {tag}...");
			let release = self.fetch_release(&client, tag).await?;
			entries.extend(self.entries_for_release(&client, &release).await?);
		}

		Ok(entries)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parse_asset_name_standard() {
		let p = parse_asset_name("bark-0.8.0-linux-x86_64").unwrap();
		assert_eq!(p.binary, "bark");
		assert_eq!(p.version, "0.8.0");
		assert_eq!(p.arch, "linux-x86_64");
	}

	#[test]
	fn parse_asset_name_beta_version() {
		let p = parse_asset_name("bark-0.1.0-beta.8-linux-x86_64").unwrap();
		assert_eq!(p.binary, "bark");
		assert_eq!(p.version, "0.1.0-beta.8");
		assert_eq!(p.arch, "linux-x86_64");
	}

	#[test]
	fn parse_asset_name_other_binary() {
		let p = parse_asset_name("captaind-0.5.0-apple-aarch64").unwrap();
		assert_eq!(p.binary, "captaind");
		assert_eq!(p.version, "0.5.0");
		assert_eq!(p.arch, "apple-aarch64");
	}

	#[test]
	fn parse_asset_name_strips_exe() {
		let p = parse_asset_name("bark-0.8.0-linux-x86_64.exe").unwrap();
		assert_eq!(p.binary, "bark");
		assert_eq!(p.arch, "linux-x86_64");
	}

	#[test]
	fn parse_asset_name_unknown_binary() {
		assert!(parse_asset_name("foo-0.8.0-linux-x86_64").is_none());
	}

	#[test]
	fn parse_asset_name_no_arch() {
		assert!(parse_asset_name("bark-0.8.0").is_none());
	}
}
