use anyhow::bail;

pub fn detect_arch() -> anyhow::Result<String> {
	let os = match std::env::consts::OS {
		"linux" => "linux",
		"macos" => "apple",
		other => bail!("unsupported OS: {other}"),
	};
	let arch = match std::env::consts::ARCH {
		"x86_64" => "x86_64",
		"aarch64" => {
			if os == "linux" { "arm64" } else { "aarch64" }
		}
		"arm" => "armv7",
		other => bail!("unsupported architecture: {other}"),
	};
	Ok(format!("{os}-{arch}"))
}
