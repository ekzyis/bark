use crate::Config;


/// The special case version we use in integration tests.
pub const BARK_VERSION_TESTING: &str = "testing";


/// Result of the version check.
#[derive(Debug)]
pub enum VersionResult {
	/// Version is ok.
	Ok,
	/// Version is old, but we can still service it.
	Outdated,
	/// Version is outdated to the extend that we cannot service it.
	Incompatible,
	/// Unknown version. Probably manually built.
	Unknown,
	/// Invalid semver version.
	Invalid(semver::Error),
	/// Special case version for our integration tests.
	Testing,
}

/// Check the bark client version for compatibility.
pub fn check_client_version(cfg: &Config, version: &str) -> VersionResult {
	if version == BARK_VERSION_TESTING {
		return VersionResult::Testing;
	}

	let version = match semver::Version::parse(version) {
		Ok(v) => v,
		Err(e) => return VersionResult::Invalid(e),
	};

	if cfg.bark_compatible_versions.iter().any(|r| r.matches(&version)) {
		return VersionResult::Ok;
	}

	if cfg.bark_outdated_versions.iter().any(|r| r.matches(&version)) {
		return VersionResult::Outdated;
	}

	if cfg.bark_incompatible_versions.iter().any(|r| r.matches(&version)) {
		return VersionResult::Incompatible;
	}

	VersionResult::Unknown
}

#[cfg(test)]
mod test {
	use super::*;

	#[test]
	fn test_alpha_version() {
		//! let's imagine we're on v0.0.0-alpha.13 on the server, and we still
		//! support version alpha.12, but nothing earlier.

		let cfg = Config {
			bark_compatible_versions: vec![">= 0.0.0-alpha.13".parse().unwrap()],
			bark_outdated_versions: vec![">= 0.0.0-alpha.12".parse().unwrap()],
			bark_incompatible_versions: vec![">= 0.0.0-alpha.0".parse().unwrap()],
			..Default::default()
		};

		let res = check_client_version(&cfg, "testing");
		assert!(matches!(res, VersionResult::Testing), "res: {res:?}");

		let res = check_client_version(&cfg, "0.0.0-alpha.14");
		assert!(matches!(res, VersionResult::Ok), "res: {res:?}");
		let res = check_client_version(&cfg, "0.0.0-alpha.13");
		assert!(matches!(res, VersionResult::Ok), "res: {res:?}");

		let res = check_client_version(&cfg, "0.0.0-alpha.12");
		assert!(matches!(res, VersionResult::Outdated), "res: {res:?}");

		let res = check_client_version(&cfg, "0.0.0-alpha.11");
		assert!(matches!(res, VersionResult::Incompatible), "res: {res:?}");
		let res = check_client_version(&cfg, "0.0.0-alpha.0");
		assert!(matches!(res, VersionResult::Incompatible), "res: {res:?}");

		let res = check_client_version(&cfg, "0.0.0-alpha");
		assert!(matches!(res, VersionResult::Unknown), "res: {res:?}");
	}
}
