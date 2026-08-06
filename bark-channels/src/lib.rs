//! The embedded-LDK node for Ark channel VTXOs (ARK #8).
//!
//! An Ark channel's funding output exists only inside a presigned,
//! never-broadcast transaction chain (VTXO exit chain + bridge transaction)
//! until a unilateral dispute. This crate assembles a *stock* rust-lightning
//! node around that fact: manual ("virtual") funding, application-fed
//! confirmations at real chain heights, and a broadcast seam whose
//! implementations capture into the embedder's own pipeline rather than
//! relay.
//!
//! [`node`] assembles the node over type-erased collaborator seams,
//! [`config`] fixes the designated channel type and `UserConfig`, and
//! [`driver`] runs the background event processing.
//!
//! The integration tests under `tests/` pin, against the exact `lightning`
//! crates.io release in the lockfile, every behavior this node depends on
//! — a version bump that changes any of them fails there first.

pub mod config;
pub mod driver;
pub mod node;
