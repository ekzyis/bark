//! Stateful, resumable, lock-protected wallet actions.
//!
//! Each "action" is a long-lived multi-step wallet operation such as a payment that:
//!
//! - claims its inputs exclusively at the start, so other actions can't pick
//!   them up,
//! - persists its progress through a linear state machine so a crash can
//!   resume from the last durable checkpoint, and
//! - holds a named [`LockManager`](crate::lock_manager::LockManager) lock for
//!   the duration of its run, so concurrent processes can't race on the same
//!   shared dataset.
//!
//! Today, only [`arkoor_send`] is implemented. Future actions (lightning
//! send, refresh, ...) will live alongside it in their own files. The shared
//! machinery here is deliberately thin: we'll extract a generic action trait
//! only once a second action makes its requirements concrete.

pub mod arkoor_send;
