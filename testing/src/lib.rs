#[macro_use]
extern crate anyhow;
#[macro_use]
extern crate async_trait;
#[macro_use]
extern crate lazy_static;

pub mod context;
pub mod constants;
pub mod daemon;
pub mod util;
pub mod bark;
pub mod postgres;
pub mod exit;

pub use context::TestContext;
pub use daemon::{Daemon, DaemonHelper};
pub use daemon::bitcoind::{Bitcoind, BitcoindConfig};
pub use daemon::electrs::{Electrs, ElectrsConfig};
pub use daemon::captaind::Captaind;
pub use daemon::barkd::Barkd;
pub use daemon::lightningd::{Lightningd, LightningdConfig};
pub use bark::Bark;


use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use bitcoin::{Amount, SignedAmount};

#[macro_export]
macro_rules! assert_eq {
	($left:expr, $right:expr $(,)?) => { std::assert_eq!($left, $right) };
	($left:expr, $right:expr, $($arg:tt)+) => { std::assert_eq!($left, $right, $($arg)+) };

	// USAGE: when a test fails and you want to see all failed assertions in one go,
	// comment out the two above lines so that the below lines will match.

	($left:expr, $right:expr $(,)?) => {
		match (&$left, &$right) {
			(left_val, right_val) => {
				if !(*left_val == *right_val) {
					println!("ASSERT FAILED: {:?} != {:?} ({}:{})",
						left_val, right_val, file!(), line!(),
					);
				}
			}
		}
	};
	($left:expr, $right:expr, $($arg:tt)+) => {
		match (&$left, &$right) {
			(left_val, right_val) => {
				if !(*left_val == *right_val) {
					println!("ASSERT FAILED: {:?} != {:?} ({}:{}): {}",
						left_val, right_val, file!(), line!(), format_args!($($arg)+),
					);
				}
			}
		}
	};
}

/// Skip the current test if any of the specified binaries are older than the
/// required minimum version. Untagged (`DIRTY`) builds always pass.
///
/// Only the `>=` operator is supported. This is intentional: using `>` or
/// bare versions would silently skip tests on future releases and break
/// backward-compatibility coverage.
///
/// ```ignore
/// require_version!(bark = ">=0.1.0-beta.7", barkd = ">=0.1.0-beta.7");
/// ```
#[macro_export]
macro_rules! require_version {
	($($bin:ident = $ver:expr),+ $(,)?) => {{
		use $crate::constants::env;
		use $crate::util::BinaryVersion;

		$(
			let ver_str: &str = $ver;
			let min_ver = ver_str.strip_prefix(">=")
				.expect(concat!(
					"require_version! only supports >=, got: ", stringify!($bin), " = ",
					stringify!($ver),
				));
			let required = semver::Version::parse(min_ver)
				.expect(concat!("invalid semver in require_version!: ", stringify!($bin)));
			let env_var = $crate::require_version!(@env_var $bin);
			match $crate::util::get_binary_version(env_var) {
				BinaryVersion::Dirty => {},
				BinaryVersion::Release(ref actual) if *actual < required => {
					eprintln!(
						"Skipping test: {} version {} is older than required {}",
						stringify!($bin), actual, required,
					);
					return;
				},
				BinaryVersion::Release(_) => {},
			}
		)+
	}};

	// Map binary names to their env var constants.
	(@env_var bark) => { env::BARK_EXEC };
	(@env_var barkd) => { env::BARKD_EXEC };
}

/// Shorthand for Amount from sats
pub fn sat<V>(sats: V) -> Amount
where
	V: TryInto<u64>,
	V::Error: fmt::Debug,
{
	Amount::from_sat(sats.try_into().expect("invalid interger"))
}

/// Shorthand for SignedAmount from sats
pub fn signed_sat<V>(sats: V) -> SignedAmount
where
	V: TryInto<i64>,
	V::Error: fmt::Debug,
{
	SignedAmount::from_sat(sats.try_into().expect("invalid signed integer"))
}

/// Shorthand for Amount from BTC
pub fn btc(btc: impl fmt::Display) -> Amount {
	Amount::from_str(&format!("{} btc", btc))
		.expect(&format!("invalid btc amount: {}", btc))
}

/// Shorthand for SignedAmount from BTC
pub fn signed_btc(btc: impl fmt::Display) -> SignedAmount {
	SignedAmount::from_str(&format!("{} btc", btc))
		.expect(&format!("invalid btc amount: {}", btc))
}

/// Shorthand for Duration in seconds.
pub fn secs(seconds: u64) -> Duration {
	Duration::from_secs(seconds)
}
