use std::path::PathBuf;

use rand::Rng;
use sha2::{Digest, Sha256};

pub fn hex_sha256(data: &[u8]) -> String {
	let hash = Sha256::digest(data);
	hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// Generate a unique temp file path for atomic file operations.
pub fn tmp_path() -> PathBuf {
	let rand: [u8; 16] = rand::rng().random();
	let hex: String = rand.iter().map(|b| format!("{b:02x}")).collect();
	std::env::temp_dir().join(format!(".bark-archivist.{hex}"))
}

/// Match a string against a pattern that may contain `*` wildcards.
pub fn matches_glob(pattern: &str, value: &str) -> bool {
	let parts: Vec<&str> = pattern.split('*').collect();
	if parts.len() == 1 {
		return pattern == value;
	}

	let mut remaining = value;

	// First part must be a prefix.
	if let Some(first) = parts.first() {
		if !first.is_empty() {
			if !remaining.starts_with(first) {
				return false;
			}
			remaining = &remaining[first.len()..];
		}
	}

	// Last part must be a suffix.
	if let Some(last) = parts.last() {
		if !last.is_empty() {
			if !remaining.ends_with(last) {
				return false;
			}
			remaining = &remaining[..remaining.len() - last.len()];
		}
	}

	// Middle parts must appear in order.
	for part in &parts[1..parts.len().saturating_sub(1)] {
		if part.is_empty() {
			continue;
		}
		match remaining.find(part) {
			Some(pos) => remaining = &remaining[pos + part.len()..],
			None => return false,
		}
	}

	true
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exact_match() {
		assert!(matches_glob("bark-0.1.0", "bark-0.1.0"));
		assert!(!matches_glob("bark-0.1.0", "bark-0.2.0"));
	}

	#[test]
	fn trailing_star() {
		assert!(matches_glob("bark-*", "bark-0.1.0-beta.8"));
		assert!(!matches_glob("bark-*", "server-0.1.0"));
	}

	#[test]
	fn leading_star() {
		assert!(matches_glob("*-beta.8", "bark-0.1.0-beta.8"));
		assert!(!matches_glob("*-beta.8", "bark-0.1.0-beta.7"));
	}

	#[test]
	fn middle_star() {
		assert!(matches_glob("bark-*-beta.8", "bark-0.1.0-beta.8"));
		assert!(!matches_glob("bark-*-beta.8", "server-0.1.0-beta.8"));
	}

	#[test]
	fn star_only() {
		assert!(matches_glob("*", "anything"));
	}

	#[test]
	fn no_wildcard_mismatch() {
		assert!(!matches_glob("bark", "barkd"));
		assert!(!matches_glob("barkd", "bark"));
	}

	#[test]
	fn empty_pattern_matches_empty() {
		assert!(matches_glob("", ""));
		assert!(!matches_glob("", "x"));
	}

	#[test]
	fn multiple_stars() {
		assert!(matches_glob("*-*-beta.*", "bark-0.1.0-beta.8"));
		assert!(!matches_glob("*-*-beta.*", "bark-0.1.0-alpha.1"));
	}

	#[test]
	fn adjacent_stars() {
		assert!(matches_glob("bark-**", "bark-0.1.0"));
	}
}
