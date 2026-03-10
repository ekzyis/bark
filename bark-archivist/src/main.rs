mod arch;
mod cache;
mod download;
mod manifest;
mod util;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use serde::Serialize;

use cache::Cache;
use manifest::ManifestEntry;
use manifest::load::{
	NamedManifest, manifest_path,
	load_all_manifests, load_manifest_by_name, load_manifest_by_path,
	read_manifest, save_manifest,
};
use manifest::gitlab::Gitlab;

/// Resolve a `--manifest` name or `--manifest-path` path to a file path.
fn resolve_manifest(dir: &Path, name: Option<&str>, path: Option<&Path>) -> PathBuf {
	match (name, path) {
		(Some(n), None) => manifest_path(dir, n),
		(None, Some(p)) => p.to_path_buf(),
		_ => unreachable!("clap ensures exactly one is provided"),
	}
}

fn default_cache_dir() -> PathBuf {
	if let Ok(home) = std::env::var("HOME") {
		PathBuf::from(home).join(".cache").join("bark-archivist")
	} else {
		PathBuf::from("/tmp/bark-archivist")
	}
}

// -- CLI -------------------------------------------------------------------

#[derive(Parser)]
#[command(name = "bark-archivist")]
#[command(about = "Download and cache ark release binaries for backward compatibility testing")]
struct Cli {
	/// Cache directory for downloaded binaries.
	#[arg(long, env = "BARK_ARCHIVIST_DIR", global = true)]
	dir: Option<PathBuf>,

	#[command(subcommand)]
	command: Command,
}

#[derive(Subcommand)]
enum Command {
	/// Download binaries from the manifest and print their paths.
	///
	/// Accepts a name (0.1.0-beta.8) to fetch all binaries, or a
	/// binary-name spec (bark-0.1.0-beta.8) to fetch a single binary.
	Fetch {
		/// Name (e.g. 0.1.0-beta.8) or binary-name spec (e.g. bark-0.1.0-beta.8).
		name: String,

		/// Target architecture (e.g. linux-x86_64). Defaults to current.
		#[arg(long)]
		arch: Option<String>,

		/// Search only this manifest (by name).
		#[arg(long, conflicts_with = "manifest_path")]
		manifest: Option<String>,

		/// Search only this manifest (by path).
		#[arg(long, conflicts_with = "manifest")]
		manifest_path: Option<PathBuf>,
	},

	/// Print shell aliases for all cached binaries. Usage: eval "$(bark-archivist env)"
	Env {
		/// Target architecture (e.g. linux-x86_64). Defaults to current.
		#[arg(long)]
		arch: Option<String>,
	},

	/// Remove all cached data (binaries and manifests).
	Clean,

	/// Manage manifests.
	Manifest {
		#[command(subcommand)]
		command: ManifestCommand,
	},

	/// Fetch (if needed) and run a binary.
	/// Usage: bark-archivist run barkd-0.1.0-beta.8 -- --config /path/to/config
	Run {
		/// Binary alias (e.g. barkd-0.1.0-beta.8, bark-my_branch).
		name: String,

		/// Arguments to pass to the binary.
		#[arg(trailing_var_arg = true, allow_hyphen_values = true)]
		args: Vec<String>,

		/// Search only this manifest (by name).
		#[arg(long, conflicts_with = "manifest_path")]
		manifest: Option<String>,

		/// Search only this manifest (by path).
		#[arg(long, conflicts_with = "manifest")]
		manifest_path: Option<PathBuf>,
	},
}

#[derive(Subcommand)]
enum ManifestCommand {
	/// Add entries to a manifest.
	Add {
		/// Manifest name.
		#[arg(required_unless_present = "manifest_path", conflicts_with = "manifest_path")]
		manifest: Option<String>,

		/// Path to manifest file.
		#[arg(long, conflicts_with = "manifest")]
		manifest_path: Option<PathBuf>,

		#[command(subcommand)]
		source: AddSource,
	},

	/// Create a new manifest.
	Create {
		/// Manifest name.
		name: String,
	},

	/// List all manifest names.
	List,

	/// Show manifest entries.
	Show {
		/// Filter to a specific manifest (by name).
		#[arg(long, conflicts_with = "manifest_path")]
		manifest: Option<String>,

		/// Filter to a specific manifest (by path).
		#[arg(long, conflicts_with = "manifest")]
		manifest_path: Option<PathBuf>,

		/// Filter by entry name (e.g. 0.1.0-beta.8).
		#[arg(long)]
		name: Option<String>,

		/// Filter by architecture (e.g. linux-x86_64).
		#[arg(long)]
		arch: Option<String>,

		/// Filter by the current system architecture.
		#[arg(long)]
		current_arch: bool,

		/// Filter by binary name (e.g. bark, barkd).
		#[arg(long)]
		binary: Option<String>,
	},

	/// Remove entries from a manifest.
	Remove {
		/// Manifest name.
		#[arg(long, required_unless_present = "manifest_path", conflicts_with = "manifest_path")]
		manifest: Option<String>,

		/// Path to manifest file.
		#[arg(long, conflicts_with = "manifest")]
		manifest_path: Option<PathBuf>,

		/// Entry name.
		#[arg(long)]
		name: String,

		/// Binary name. If omitted, removes all entries for the name.
		#[arg(long)]
		binary: Option<String>,

		/// Architecture. If omitted, removes all archs.
		#[arg(long)]
		arch: Option<String>,
	},

	/// Remove all entries that are not cached locally.
	Prune,
}

#[derive(Subcommand)]
enum AddSource {
	/// Add a single binary entry manually.
	Manual {
		/// Binary name (e.g. bark, barkd, captaind).
		#[arg(long)]
		binary: String,

		/// Entry name (e.g. 0.1.0-beta.8, my_branch).
		#[arg(long)]
		name: String,

		/// Path to a local binary file.
		#[arg(long, conflicts_with = "url")]
		path: Option<PathBuf>,

		/// URL to download the binary from.
		#[arg(long, conflicts_with = "path")]
		url: Option<String>,

		/// SHA-256 hash of the binary. Computed automatically for --path.
		#[arg(long)]
		sha256: Option<String>,

		/// Target architecture (e.g. linux-x86_64). Defaults to current.
		#[arg(long)]
		arch: Option<String>,
	},

	/// Register a locally built binary.
	///
	/// Binary name is inferred from the file name. Architecture is detected
	/// automatically.
	Local {
		/// Name for this build (e.g. branch name).
		#[arg(long)]
		name: String,

		/// Path to the binary.
		path: PathBuf,
	},

	/// Import releases from a GitLab release tag.
	Gitlab {
		/// Release tag (e.g. bark-0.8.0, server-0.5.0). Supports globs (e.g. bark-*).
		tag: String,

		/// GitLab project ID.
		#[arg(long, default_value_t = 75519706)]
		project_id: u64,

		/// GitLab API base URL.
		#[arg(long, default_value = "https://gitlab.com/api/v4/projects")]
		api_base: String,
	},
}

// -- Helpers ---------------------------------------------------------------

/// A manifest entry enriched with source and cache status.
#[derive(Serialize)]
struct ManifestListEntry<'a> {
	#[serde(flatten)]
	entry: &'a ManifestEntry,
	source: &'a str,
	cached: bool,
}

fn list_json(cache: &Cache, entries: &[(&str, &ManifestEntry)]) -> anyhow::Result<()> {
	let enriched: Vec<_> = entries.iter().map(|(source, entry)| {
		let cached = cache.is_cached(entry);
		ManifestListEntry { entry, source, cached }
	}).collect();
	let json = serde_json::to_string_pretty(&enriched)
		.context("failed to serialize manifest")?;
	println!("{json}");
	Ok(())
}

/// Load manifests based on --manifest / --manifest-path: all if neither, one if either.
fn load_manifests(
	dir: &Path,
	name: Option<&str>,
	path: Option<&Path>,
) -> anyhow::Result<Vec<NamedManifest>> {
	match (name, path) {
		(Some(n), None) => Ok(vec![load_manifest_by_name(dir, n)?]),
		(None, Some(p)) => Ok(vec![load_manifest_by_path(p)?]),
		(None, None) => load_all_manifests(dir),
		_ => unreachable!("clap ensures at most one is provided"),
	}
}

// -- Env -------------------------------------------------------------------

/// Print shell aliases for all binaries from all manifests.
fn print_env_aliases(manifests: &[NamedManifest], arch: &str) -> anyhow::Result<()> {
	let exe = std::env::current_exe()
		.context("failed to determine bark-archivist executable path")?;
	let exe = exe.display();

	for nm in manifests {
		for entry in &nm.manifest.entries {
			if entry.arch != arch {
				continue;
			}
			let alias = format!("{}-{}", entry.binary, entry.name);
			println!("alias {alias}='{exe} run {alias}'");
		}
	}

	Ok(())
}

// -- Main ------------------------------------------------------------------

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	let cli = Cli::parse();
	let dir = cli.dir.unwrap_or_else(default_cache_dir);
	let cache = Cache::new(dir.clone());
	let current_arch = arch::detect_arch()?;

	match cli.command {
		Command::Fetch { name: spec, arch, manifest, manifest_path } => {
			let arch = arch.as_deref().unwrap_or(&current_arch);
			let manifests = load_manifests(&dir, manifest.as_deref(), manifest_path.as_deref())?;

			// Match entries by full_name or name, with glob support.
			let entries: Vec<_> = manifests.iter()
				.flat_map(|m| m.manifest.entries.iter())
				.filter(|e| e.arch == arch && util::matches_glob(&spec, &e.full_name()))
				.collect();
			if entries.is_empty() {
				bail!("no manifest entries for {spec} ({arch})");
			}
			let futs: Vec<_> = entries.iter()
				.map(|e| cache.fetch(e))
				.collect();
			let results = futures::future::join_all(futs).await;
			for result in results {
				println!("{}", result?.display());
			}
		}
		Command::Clean => {
			if dir.exists() {
				fs::remove_dir_all(&dir)
					.with_context(|| format!("failed to remove {}", dir.display()))?;
				eprintln!("removed {}", dir.display());
			} else {
				eprintln!("nothing to clean ({})", dir.display());
			}
		}
		Command::Env { arch } => {
			let arch = arch.as_deref().unwrap_or(&current_arch);
			let manifests = load_manifests(&dir, None, None)?;
			print_env_aliases(&manifests, &arch)?;
		}
		Command::Run { name, args, manifest, manifest_path } => {
			let manifests = load_manifests(&dir, manifest.as_deref(), manifest_path.as_deref())?;
			let entry = manifests.iter()
				.flat_map(|m| m.manifest.entries.iter())
				.find(|e| e.arch == current_arch && e.full_name() == name)
				.with_context(|| format!("no manifest entry for {name} ({current_arch})"))?;
			let path = cache.fetch(entry).await?;
			let status = std::process::Command::new(&path)
				.args(&args)
				.status()
				.with_context(|| format!("failed to execute {}", path.display()))?;
			std::process::exit(status.code().unwrap_or(1));
		}
		Command::Manifest { command } => match command {
			ManifestCommand::Add { manifest, manifest_path: mp, source } => {
				if manifest.as_deref() == Some("default") {
					bail!("cannot modify the built-in 'default' manifest");
				}
				let manifest_file = resolve_manifest(&dir, manifest.as_deref(), mp.as_deref());
				match source {
				AddSource::Manual { binary, name, path, url, sha256, arch } => {
					let arch = arch.unwrap_or_else(|| current_arch.to_string());
					let (sha256, url) = if let Some(src) = &path {
						if !src.is_file() {
							bail!("binary not found at {}", src.display());
						}
						(cache.import(&binary, src)?, None)
					} else if let Some(url) = &url {
						let sha256 = match &sha256 {
							Some(h) => h.clone(),
							None => {
								let tmp = download::download(url).await?;
								cache.import(&binary, &tmp)?
							}
						};
						(sha256, Some(url.clone()))
					} else {
						bail!("--path or --url is required");
					};

					let mut m = read_manifest(&manifest_file)?;
					m.add(ManifestEntry {
						binary, name, arch, sha256, url,
					});
					save_manifest(&manifest_file, &m)?;
				}
				AddSource::Local { name, path } => {
					let binary = path.file_name()
						.and_then(|n| n.to_str())
						.context("cannot determine binary name from path")?
						.to_string();
					let tmp = util::tmp_path();
					fs::copy(&path, &tmp)
						.with_context(|| format!("failed to copy {}", path.display()))?;
					let sha256 = cache.import(&binary, &tmp)?;

					let mut m = read_manifest(&manifest_file)?;
					m.add(ManifestEntry {
						binary, name, arch: current_arch.to_string(), sha256, url: None,
					});
					save_manifest(&manifest_file, &m)?;
				}
				AddSource::Gitlab { tag, project_id, api_base } => {
					let gl = Gitlab { project_id, api_base };
					let entries = gl.entries_for_tag_filter(&tag).await?;
					let mut m = read_manifest(&manifest_file)?;
					let count = entries.len();
					for entry in entries {
						m.add(entry);
					}
					save_manifest(&manifest_file, &m)?;
					eprintln!("added {count} entries");
				}
			}},
			ManifestCommand::Create { name } => {
				if name == "default" {
					bail!("cannot create a manifest named 'default' (reserved)");
				}
				let path = manifest_path(&dir, &name);
				if let Some(parent) = path.parent() {
					fs::create_dir_all(parent)?;
				}
				if !path.exists() {
					fs::write(&path, "")?;
					eprintln!("created manifest '{name}'");
				} else {
					eprintln!("manifest '{name}' already exists");
				}
			}
			ManifestCommand::List => {
				let manifests = load_manifests(&dir, None, None)?;
				for m in &manifests {
					println!("{}", m.name);
				}
			}
			ManifestCommand::Show { manifest, manifest_path: mp, name, arch, current_arch: use_current_arch, binary } => {
				let arch = if use_current_arch {
					Some(current_arch.to_string())
				} else {
					arch
				};
				let manifests = load_manifests(&dir, manifest.as_deref(), mp.as_deref())?;
				let entries: Vec<_> = manifests.iter()
					.flat_map(|m| m.manifest.entries.iter().map(move |e| (m.name.as_str(), e)))
					.filter(|(_, e)| {
						if let Some(ref n) = name {
							if e.name != *n { return false; }
						}
						if let Some(ref a) = arch {
							if e.arch != *a { return false; }
						}
						if let Some(ref b) = binary {
							if e.binary != *b { return false; }
						}
						true
					})
					.collect();
				list_json(&cache, &entries)?;
			}
			ManifestCommand::Remove { manifest, manifest_path: mp, name, binary, arch } => {
				let manifest_file = resolve_manifest(&dir, manifest.as_deref(), mp.as_deref());
				let mut m = read_manifest(&manifest_file)?;
				let removed = m.remove(&name, binary.as_deref(), arch.as_deref());
				save_manifest(&manifest_file, &m)?;
				eprintln!("removed {removed} entries");
			}
			ManifestCommand::Prune => {
				let mdir = dir.join("manifests");

				// Step 1: Remove manifest entries that aren't cached.
				let mut pruned_entries = 0usize;
				if mdir.is_dir() {
					let mut dir_entries: Vec<_> = fs::read_dir(&mdir)?
						.filter_map(|e| e.ok())
						.filter(|e| e.path().extension().is_some_and(|ext| ext == "toml"))
						.collect();
					dir_entries.sort_by_key(|e| e.file_name());
					for entry in dir_entries {
						let path = entry.path();
						let mut m = read_manifest(&path)?;
						let before = m.entries.len();
						m.entries.retain(|e| cache.is_cached(e));
						let pruned = before - m.entries.len();
						if pruned > 0 {
							save_manifest(&path, &m)?;
							let name = path.file_stem()
								.and_then(|s| s.to_str())
								.unwrap_or("unknown");
							eprintln!("pruned {pruned} entries from '{name}'");
						}
						pruned_entries += pruned;
					}
				}

				// Step 2: Collect all sha256 hashes referenced by any manifest.
				let manifests = load_manifests(&dir, None, None)?;
				let referenced: HashSet<&str> = manifests.iter()
					.flat_map(|m| m.manifest.entries.iter())
					.map(|e| e.sha256.as_str())
					.collect();

				// Step 3: Remove cached binaries not referenced by any manifest.
				let bins_dir = cache.bins_dir();
				let mut pruned_files = 0usize;
				if bins_dir.is_dir() {
					for entry in fs::read_dir(&bins_dir)?.filter_map(|e| e.ok()) {
						let sha_dir = entry.path();
						if !sha_dir.is_dir() {
							continue;
						}
						let sha = entry.file_name();
						let sha = sha.to_str().unwrap_or("");
						if !referenced.contains(sha) {
							let count = fs::read_dir(&sha_dir)?
								.filter_map(|e| e.ok())
								.count();
							fs::remove_dir_all(&sha_dir)?;
							pruned_files += count;
						}
					}
				}

				eprintln!("pruned {pruned_entries} manifest entries, {pruned_files} cached binaries");
			}
		},
	}

	Ok(())
}
