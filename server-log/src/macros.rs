
#[macro_export]
macro_rules! impl_slog {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		impl $crate::LogMsg for $name {
			const LOGID: &'static str = stringify!($name);
			const LEVEL: tracing::Level = tracing::Level::$lvl;
			const MSG: &'static str = $msg;
		}
	};
	($name:ident, subsystem = $subsys:literal, $lvl:ident, $msg:expr $(,)?) => {
		impl $crate::LogMsg for $name {
			const LOGID: &'static str = stringify!($name);
			const LEVEL: tracing::Level = tracing::Level::$lvl;
			const MSG: &'static str = $msg;
			const SUBSYSTEM: &'static str = $subsys;
		}
	};
	($name:ident, subsystem = $subsys:literal, operation = $op:literal, $lvl:ident, $msg:expr $(,)?) => {
		impl $crate::LogMsg for $name {
			const LOGID: &'static str = stringify!($name);
			const LEVEL: tracing::Level = tracing::Level::$lvl;
			const MSG: &'static str = $msg;
			const SUBSYSTEM: &'static str = $subsys;
			const OPERATION: &'static str = $op;
		}
	};
}

/// Implement [`LogMsg`] (with `SUBSYSTEM = "lightning"`) and [`LightningLogMsg`]
/// for a struct in the lightning subsystem. The struct MUST carry a field named
/// `payment_hash: PaymentHash`; if it doesn't, the generated trait impl fails
/// to compile.
#[macro_export]
macro_rules! impl_slog_lightning {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "lightning", $lvl, $msg);
		impl $crate::LightningLogMsg for $name {
			fn payment_hash(&self) -> ::ark::lightning::PaymentHash {
				self.payment_hash
			}
		}
	};
}

/// Same as [`impl_slog_lightning!`] but additionally tags the event with
/// `OPERATION = "send"` (outbound lightning payment flow).
#[macro_export]
macro_rules! impl_slog_lightning_send {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "lightning", operation = "send", $lvl, $msg);
		impl $crate::LightningLogMsg for $name {
			fn payment_hash(&self) -> ::ark::lightning::PaymentHash {
				self.payment_hash
			}
		}
	};
}

/// Lightning subsystem event that doesn't carry a `payment_hash` (e.g. xpay
/// process lifecycle events). Only sets the subsystem label; no
/// [`LightningLogMsg`] impl. Prefer [`impl_slog_lightning!`] /
/// [`impl_slog_lightning_send!`] / [`impl_slog_lightning_recv!`] when the
/// event does carry a payment hash.
#[macro_export]
macro_rules! impl_slog_lightning_misc {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "lightning", $lvl, $msg);
	};
}

/// Same as [`impl_slog_lightning!`] but additionally tags the event with
/// `OPERATION = "receive"` (inbound lightning payment flow).
#[macro_export]
macro_rules! impl_slog_lightning_recv {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "lightning", operation = "receive", $lvl, $msg);
		impl $crate::LightningLogMsg for $name {
			fn payment_hash(&self) -> ::ark::lightning::PaymentHash {
				self.payment_hash
			}
		}
	};
}

/// Implement [`LogMsg`] (with `SUBSYSTEM = "rounds"`) and [`RoundLogMsg`] for a
/// struct in the rounds subsystem. The struct MUST carry a field named
/// `round_seq: RoundSeq`; if it doesn't, the generated trait impl fails to
/// compile. Used for events that don't fit a specific phase (errors, fatal
/// states). For events in a specific phase, prefer the per-operation variants:
/// `impl_slog_round_start!`, `_register!`, `_sign!`, `_finalize!`, `_hark!`.
#[macro_export]
macro_rules! impl_slog_round {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "rounds", $lvl, $msg);
		impl $crate::RoundLogMsg for $name {
			fn round_seq(&self) -> ::ark::rounds::RoundSeq {
				self.round_seq
			}
		}
	};
}

/// Round event in the `start` phase. Sets `operation = "start"`. Enforces
/// `round_seq: RoundSeq` via [`RoundLogMsg`].
#[macro_export]
macro_rules! impl_slog_round_start {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "rounds", operation = "start", $lvl, $msg);
		impl $crate::RoundLogMsg for $name {
			fn round_seq(&self) -> ::ark::rounds::RoundSeq {
				self.round_seq
			}
		}
	};
}

/// Round event in the `register` (payment-registration) phase. Sets
/// `operation = "register"`. Enforces `round_seq: RoundSeq` +
/// `attempt_seq: usize` via [`RoundLogMsg`] / [`RoundAttemptLogMsg`].
#[macro_export]
macro_rules! impl_slog_round_register {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "rounds", operation = "register", $lvl, $msg);
		impl $crate::RoundLogMsg for $name {
			fn round_seq(&self) -> ::ark::rounds::RoundSeq {
				self.round_seq
			}
		}
		impl $crate::RoundAttemptLogMsg for $name {
			fn attempt_seq(&self) -> usize {
				self.attempt_seq
			}
		}
	};
}

/// Round event in the `sign` (VTXO-tree signing) phase. Sets
/// `operation = "sign"`. Enforces `round_seq` + `attempt_seq`.
#[macro_export]
macro_rules! impl_slog_round_sign {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "rounds", operation = "sign", $lvl, $msg);
		impl $crate::RoundLogMsg for $name {
			fn round_seq(&self) -> ::ark::rounds::RoundSeq {
				self.round_seq
			}
		}
		impl $crate::RoundAttemptLogMsg for $name {
			fn attempt_seq(&self) -> usize {
				self.attempt_seq
			}
		}
	};
}

/// Round event in the `finalize` (broadcast + finish) phase. Sets
/// `operation = "finalize"`. Enforces `round_seq` + `attempt_seq` +
/// `server_duration`.
#[macro_export]
macro_rules! impl_slog_round_finalize {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "rounds", operation = "finalize", $lvl, $msg);
		impl $crate::RoundLogMsg for $name {
			fn round_seq(&self) -> ::ark::rounds::RoundSeq {
				self.round_seq
			}
		}
		impl $crate::RoundAttemptLogMsg for $name {
			fn attempt_seq(&self) -> usize {
				self.attempt_seq
			}
		}
		impl $crate::RoundFinalizeLogMsg for $name {
			fn server_duration(&self) -> ::core::time::Duration {
				self.server_duration
			}
		}
	};
}

/// hArk-level round event (no `round_seq` involved — these are leaf/forfeit
/// signing or cleanup operations). Sets `subsystem = "rounds"`,
/// `operation = "hark"`. No additional field enforcement.
#[macro_export]
macro_rules! impl_slog_round_hark {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "rounds", operation = "hark", $lvl, $msg);
	};
}

/// Rounds-subsystem event that doesn't carry a `round_seq` (e.g. sync errors
/// or pre-round funding-tx construction). Only sets the subsystem label.
/// Prefer [`impl_slog_round!`] / the per-phase variants when the event does
/// carry a round seq.
#[macro_export]
macro_rules! impl_slog_round_misc {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "rounds", $lvl, $msg);
	};
}

/// Round-register event that doesn't carry a `round_seq` (e.g. delegated
/// non-interactive registrations that happen before a round number is
/// assigned). Sets `subsystem = "rounds"`, `operation = "register"`, with no
/// field enforcement.
#[macro_export]
macro_rules! impl_slog_round_register_misc {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "rounds", operation = "register", $lvl, $msg);
	};
}

// ---------------------------------------------------------------------------
// Per-subsystem convenience wrappers. Each just sets the subsystem label;
// they exist so call sites don't have to repeat `subsystem = "..."`. Add
// field-enforcement (à la LightningLogMsg / RoundLogMsg) here if the
// subsystem ever grows a shared invariant.
// ---------------------------------------------------------------------------

#[macro_export]
macro_rules! impl_slog_arkoor {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "arkoor", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! impl_slog_board {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "board", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! impl_slog_chain {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "chain", $lvl, $msg);
		impl $crate::ChainLogMsg for $name {
			fn block_height(&self) -> ::bitcoin_ext::BlockHeight {
				self.block_height
			}
		}
	};
}

#[macro_export]
macro_rules! impl_slog_database {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "database", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! impl_slog_fee_estimator {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "fee_estimator", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! impl_slog_flux {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "flux", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! impl_slog_locks {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "locks", $lvl, $msg);
		impl $crate::LocksLogMsg for $name {
			fn name(&self) -> &str { &self.name }
		}
	};
}

#[macro_export]
macro_rules! impl_slog_mailbox {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "mailbox", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! impl_slog_offboards {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "offboards", $lvl, $msg);
		impl $crate::OffboardLogMsg for $name {
			fn offboard_txid(&self) -> ::bitcoin::Txid {
				self.offboard_txid
			}
		}
	};
}

#[macro_export]
macro_rules! impl_slog_system {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "system", $lvl, $msg);
	};
}

/// Per-tweak event in the `tweaks` subsystem. Enforces `pubkey: PublicKey` via
/// [`TweakLogMsg`]. Batch/cleanup events use [`impl_slog_tweaks_batch!`].
#[macro_export]
macro_rules! impl_slog_tweaks {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "tweaks", $lvl, $msg);
		impl $crate::TweakLogMsg for $name {
			fn pubkey(&self) -> ::bitcoin::secp256k1::PublicKey {
				self.pubkey
			}
		}
	};
}

/// Batch/cleanup event in the `tweaks` subsystem (no per-tweak `pubkey`).
/// Use [`impl_slog_tweaks!`] for events that target a single tweak.
#[macro_export]
macro_rules! impl_slog_tweaks_batch {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "tweaks", $lvl, $msg);
	};
}

/// Per-tx event in the `txindex` subsystem. Enforces `txid: Txid` via
/// [`TxIndexLogMsg`]. Lifecycle/completion events use [`impl_slog_txindex_batch!`].
#[macro_export]
macro_rules! impl_slog_txindex {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "txindex", $lvl, $msg);
		impl $crate::TxIndexLogMsg for $name {
			fn txid(&self) -> ::bitcoin::Txid {
				self.txid
			}
		}
	};
}

/// Lifecycle/completion event in the `txindex` subsystem (no per-tx `txid`).
/// Use [`impl_slog_txindex!`] for events that target a single tx.
#[macro_export]
macro_rules! impl_slog_txindex_batch {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "txindex", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! impl_slog_vtxopool {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "vtxopool", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! impl_slog_wallet {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "wallet", $lvl, $msg);
		impl $crate::WalletLogMsg for $name {
			fn wallet(&self) -> &str { &self.wallet }
		}
	};
}

#[macro_export]
macro_rules! impl_slog_watchman {
	($name:ident, $lvl:ident, $msg:expr $(,)?) => {
		$crate::impl_slog!($name, subsystem = "watchman", $lvl, $msg);
	};
}

#[macro_export]
macro_rules! slog {
	($struct:ident) => {{
		tracing::event!(
			<$crate::$struct as $crate::LogMsg>::LEVEL,
			{
				slog_id = <$crate::$struct as $crate::LogMsg>::LOGID,
				slog_subsystem = <$crate::$struct as $crate::LogMsg>::SUBSYSTEM,
				slog_operation = <$crate::$struct as $crate::LogMsg>::OPERATION
			},
			"{}",
			<$crate::$struct as $crate::LogMsg>::MSG
		);
	}};
	($struct:ident, $($args:tt)+) => {{
		#[allow(deprecated)]
		let temp = $crate::$struct { $($args)* };
		let data_json = serde_json::to_string(&temp)
			.unwrap_or_else(|_| "json serialization error".into());
		tracing::event!(
			<$crate::$struct as $crate::LogMsg>::LEVEL,
			{
				slog_id = <$crate::$struct as $crate::LogMsg>::LOGID,
				slog_subsystem = <$crate::$struct as $crate::LogMsg>::SUBSYSTEM,
				slog_operation = <$crate::$struct as $crate::LogMsg>::OPERATION,
				slog_data_json = data_json
			},
			"{}",
			<$crate::$struct as $crate::LogMsg>::MSG
		);
	}};
}
