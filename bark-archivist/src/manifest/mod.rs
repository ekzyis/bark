pub mod gitlab;
pub mod load;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
pub struct ManifestEntry {
	pub binary: String,
	pub name: String,
	pub arch: String,
	pub sha256: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub url: Option<String>,
}

impl ManifestEntry {
	/// The full name: `"{binary}-{name}"`, e.g. `"barkd-0.1.0-beta.8"`.
	pub fn full_name(&self) -> String {
		format!("{}-{}", self.binary, self.name)
	}
}

#[derive(Serialize, Deserialize)]
pub struct Manifest {
	#[serde(default, rename = "binary")]
	pub entries: Vec<ManifestEntry>,
}

impl Default for Manifest {
	fn default() -> Self {
		Self { entries: Vec::new() }
	}
}

impl Manifest {
	pub fn add(&mut self, entry: ManifestEntry) {
		// Replace existing entry with same key.
		self.entries.retain(|r| {
			!(r.binary == entry.binary && r.name == entry.name && r.arch == entry.arch)
		});
		self.entries.push(entry);
	}

	pub fn remove(&mut self, name: &str, binary: Option<&str>, arch: Option<&str>) -> usize {
		let before = self.entries.len();
		self.entries.retain(|r| {
			if r.name != name {
				return true;
			}
			if let Some(b) = binary {
				if r.binary != b {
					return true;
				}
			}
			if let Some(a) = arch {
				if r.arch != a {
					return true;
				}
			}
			false
		});
		before - self.entries.len()
	}
}

