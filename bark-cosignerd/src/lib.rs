//! Cosigner daemon for Ark rounds.
//!
//! Registers with a captaind via `CosignerService`, subscribes to round
//! events, and contributes musig partial signatures for every attempt of
//! every round. See `bark-cosignerd/cosignerd.default.toml` for config
//! defaults and `bark-cosignerd --help` for CLI usage.

pub mod config;
pub mod daemon;

pub use crate::config::Config;
pub use crate::daemon::Daemon;
