use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};

use crate::download;
use crate::manifest::ManifestEntry;
use crate::util::hex_sha256;

pub struct Cache {
	dir: PathBuf,
}

impl Cache {
	pub fn new(dir: PathBuf) -> Self {
		Self { dir }
	}

	/// Path where a binary would be cached: `{dir}/bins/{sha256}/{binary}`.
	pub fn exec_path(&self, entry: &ManifestEntry) -> PathBuf {
		self.dir.join("bins").join(&entry.sha256).join(&entry.binary)
	}

	pub fn is_cached(&self, entry: &ManifestEntry) -> bool {
		self.exec_path(entry).is_file()
	}

	/// Fetch a binary, downloading it if not already cached.
	/// Returns the path to the cached executable.
	pub async fn fetch(&self, entry: &ManifestEntry) -> anyhow::Result<PathBuf> {
		let dest = self.exec_path(entry);

		if dest.is_file() {
			return Ok(dest);
		}

		let url = entry.url.as_deref()
			.with_context(|| format!(
				"no url for {} {} ({}), and not in cache",
				entry.binary, entry.name, entry.arch,
			))?;

		let tmp = download::download(url).await?;

		// Verify checksum before importing.
		let data = fs::read(&tmp)?;
		if hex_sha256(&data) != entry.sha256 {
			fs::remove_file(&tmp).ok();
			bail!(
				"sha256 mismatch for {} {} ({}): expected {}",
				entry.binary, entry.name, entry.arch, entry.sha256,
			);
		}

		self.move_into_cache(&entry.binary, &tmp, &entry.sha256)?;
		Ok(dest)
	}

	/// Move a local binary file into the cache. Returns the sha256 hash.
	pub fn import(&self, binary: &str, src: &Path) -> anyhow::Result<String> {
		let sha256 = hex_sha256(&fs::read(src)?);
		self.move_into_cache(binary, src, &sha256)?;
		Ok(sha256)
	}

	fn move_into_cache(&self, binary: &str, src: &Path, sha256: &str) -> anyhow::Result<()> {
		let dest = self.dir.join("bins").join(sha256).join(binary);

		if dest.is_file() {
			return Ok(());
		}

		let dest_dir = dest.parent().unwrap();
		fs::create_dir_all(dest_dir)?;

		fs::rename(src, &dest).or_else(|_| {
			fs::copy(src, &dest)?;
			fs::remove_file(src)?;
			Ok::<_, anyhow::Error>(())
		}).with_context(|| format!("failed to move {} to {}", src.display(), dest.display()))?;

		fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;

		Ok(())
	}

	/// The bins directory: `{dir}/bins`.
	pub fn bins_dir(&self) -> PathBuf {
		self.dir.join("bins")
	}
}
