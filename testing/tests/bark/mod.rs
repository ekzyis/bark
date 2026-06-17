//! Integration tests for the bark CLI binary.
//!
//! Tests that exercise the daemon-backed `Bark` wrapper now live under
//! `tests/barkd/`. This module retains only tests that genuinely require
//! the CLI-exec path (`ctx.bark_cli(...)`).

mod arkoor;
mod base;
mod payment_request;
mod create;
mod exit;
mod fees;
mod lightning;
mod mailbox;
mod offboard;
mod recover;
mod round;
mod vtxos;
