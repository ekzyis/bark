use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;

use super::Manifest;

pub struct NamedManifest {
	pub name: String,
	pub manifest: Manifest,
}

pub fn read_manifest(path: &Path) -> anyhow::Result<Manifest> {
	let content = match fs::read_to_string(path) {
		Ok(c) => c,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Manifest::default()),
		Err(e) => return Err(anyhow::Error::new(e)
			.context(format!("failed to read manifest at {}", path.display()))),
	};
	if content.is_empty() {
		return Ok(Manifest::default());
	}
	toml::from_str(&content)
		.with_context(|| format!("failed to parse manifest at {}", path.display()))
}

/// Serialize and write a manifest to disk.
pub fn save_manifest(path: &Path, manifest: &Manifest) -> anyhow::Result<()> {
	let content = toml::to_string_pretty(manifest)
		.context("failed to serialize manifest")?;

	if let Some(parent) = path.parent() {
		fs::create_dir_all(parent)?;
	}

	fs::write(path, content.as_bytes())
		.with_context(|| format!("failed to write manifest to {}", path.display()))
}

const DEFAULT_MANIFEST: &str = include_str!("../../default.toml");

pub fn default_manifest() -> Manifest {
	toml::from_str(DEFAULT_MANIFEST).expect("default.toml is not valid TOML")
}

/// Load a manifest from a file path.
pub fn load_manifest_by_path(path: &Path) -> anyhow::Result<NamedManifest> {
	let manifest = read_manifest(path)?;
	let name = path.file_stem()
		.and_then(|s| s.to_str())
		.unwrap_or("custom")
		.to_string();
	Ok(NamedManifest { name, manifest })
}

/// Resolve a manifest name to its file path: `{datadir}/manifests/{name}.toml`.
pub fn manifest_path(datadir: &Path, name: &str) -> PathBuf {
	datadir.join("manifests").join(format!("{name}.toml"))
}

/// Load a manifest by name from the data directory.
pub fn load_manifest_by_name(datadir: &Path, name: &str) -> anyhow::Result<NamedManifest> {
	let path = manifest_path(datadir, name);
	if !path.exists() {
		anyhow::bail!("manifest '{name}' not found at {}", path.display());
	}
	load_manifest_by_path(&path)
}

/// Load all manifests: the built-in default plus every `.toml` in the manifests dir.
pub fn load_all_manifests(datadir: &Path) -> anyhow::Result<Vec<NamedManifest>> {
	let manifests_dir = datadir.join("manifests");
	let mut result = vec![NamedManifest {
		name: "default".to_string(),
		manifest: default_manifest(),
	}];

	if manifests_dir.is_dir() {
		let mut dir_entries: Vec<_> = fs::read_dir(&manifests_dir)?
			.filter_map(|e| e.ok())
			.filter(|e| e.path().extension().is_some_and(|ext| ext == "toml"))
			.collect();
		dir_entries.sort_by_key(|e| e.file_name());

		for entry in dir_entries {
			let nm = load_manifest_by_path(&entry.path())?;
			result.push(nm);
		}
	}

	Ok(result)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::manifest::ManifestEntry;

	fn test_dir(name: &str) -> PathBuf {
		let dir = std::env::temp_dir()
			.join("bark-archivist-test")
			.join("load")
			.join(name);
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	fn test_entry(binary: &str, name: &str) -> ManifestEntry {
		ManifestEntry {
			binary: binary.to_string(),
			name: name.to_string(),
			arch: "linux-x86_64".to_string(),
			sha256: "deadbeef".to_string(),
			url: None,
		}
	}

	fn write_test_manifest(path: &Path, entries: &[(&str, &str)]) {
		let mut m = Manifest::default();
		for &(binary, name) in entries {
			m.add(test_entry(binary, name));
		}
		save_manifest(path, &m).unwrap();
	}

	#[test]
	fn default_manifest_is_valid() {
		let _ = default_manifest();
	}

	#[test]
	fn by_path_loads_manifest() {
		let dir = test_dir("by-path");
		let path = dir.join("custom.toml");
		write_test_manifest(&path, &[("bark", "1.0.0"), ("barkd", "1.0.0")]);

		let nm = load_manifest_by_path(&path).unwrap();
		assert_eq!(nm.name, "custom");
		assert_eq!(nm.manifest.entries.len(), 2);
	}

	#[test]
	fn by_path_empty_file() {
		let dir = test_dir("by-path-empty");
		let path = dir.join("empty.toml");
		fs::write(&path, "").unwrap();

		let nm = load_manifest_by_path(&path).unwrap();
		assert_eq!(nm.name, "empty");
		assert!(nm.manifest.entries.is_empty());
	}

	#[test]
	fn by_name_resolves_to_path() {
		let dir = test_dir("by-name");
		let mdir = dir.join("manifests");
		fs::create_dir_all(&mdir).unwrap();
		write_test_manifest(&mdir.join("releases.toml"), &[("bark", "2.0.0")]);

		let nm = load_manifest_by_name(&dir, "releases").unwrap();
		assert_eq!(nm.name, "releases");
		assert_eq!(nm.manifest.entries.len(), 1);
	}

	#[test]
	fn by_name_not_found() {
		let dir = test_dir("by-name-missing");
		let result = load_manifest_by_name(&dir, "nonexistent");
		assert!(result.is_err());
	}

	#[test]
	fn load_all_includes_default_and_user() {
		let dir = test_dir("load-all");
		let mdir = dir.join("manifests");
		fs::create_dir_all(&mdir).unwrap();
		write_test_manifest(&mdir.join("alpha.toml"), &[("bark", "a")]);
		write_test_manifest(&mdir.join("beta.toml"), &[("bark", "b")]);

		let manifests = load_all_manifests(&dir).unwrap();
		assert_eq!(manifests.len(), 3); // default + alpha + beta
		assert_eq!(manifests[0].name, "default");
		assert_eq!(manifests[1].name, "alpha");
		assert_eq!(manifests[2].name, "beta");
	}

	#[test]
	fn load_all_empty_manifests_dir() {
		let dir = test_dir("load-all-empty");
		fs::create_dir_all(dir.join("manifests")).unwrap();

		let manifests = load_all_manifests(&dir).unwrap();
		assert_eq!(manifests.len(), 1);
		assert_eq!(manifests[0].name, "default");
	}

	#[test]
	fn load_all_ignores_non_toml_files() {
		let dir = test_dir("non-toml");
		let mdir = dir.join("manifests");
		fs::create_dir_all(&mdir).unwrap();
		fs::write(mdir.join("notes.txt"), "not a manifest").unwrap();
		write_test_manifest(&mdir.join("real.toml"), &[("bark", "1.0.0")]);

		let manifests = load_all_manifests(&dir).unwrap();
		assert_eq!(manifests.len(), 2); // default + real
		assert_eq!(manifests[1].name, "real");
	}

	#[test]
	fn manifest_path_resolves() {
		let dir = PathBuf::from("/tmp/fake");
		let path = manifest_path(&dir, "releases");
		assert_eq!(path, PathBuf::from("/tmp/fake/manifests/releases.toml"));
	}

	#[test]
	fn save_and_read_roundtrip() {
		let dir = test_dir("save-roundtrip");
		let path = dir.join("test.toml");

		let mut m = Manifest::default();
		m.add(test_entry("bark", "1.0.0"));
		m.add(test_entry("barkd", "1.0.0"));
		save_manifest(&path, &m).unwrap();

		let loaded = read_manifest(&path).unwrap();
		assert_eq!(loaded.entries.len(), 2);
		assert!(loaded.entries.iter().any(|e| e.binary == "bark" && e.name == "1.0.0"));
		assert!(loaded.entries.iter().any(|e| e.binary == "barkd" && e.name == "1.0.0"));
	}
}
