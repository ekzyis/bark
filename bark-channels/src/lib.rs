//! Embedded-LDK node harness for Ark channel VTXOs (ARK #8).
//!
//! An Ark channel's funding output exists only inside a presigned,
//! never-broadcast transaction chain (VTXO exit chain + bridge transaction)
//! until a unilateral dispute. This crate assembles a *stock* rust-lightning
//! node around that fact: manual ("virtual") funding, application-fed
//! confirmations at real chain heights, a capture-only transaction
//! broadcaster, and external-input fee bumping.
//!
//! The integration tests under `tests/` pin, against the exact `lightning`
//! crates.io release in the lockfile, every behavior this harness depends
//! on — a version bump that changes any of them fails there first.
