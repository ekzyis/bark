use bitcoin::FeeRate;
use serde::{Deserialize, Serialize};


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeeEstimateFallback {
	pub error: String,
}
impl_slog_fee_estimator!(FeeEstimateFallback, WARN,
	"fee estimation failed, using fallback fee rates");


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeeRatesUpdated {
	#[serde(with = "crate::serde_utils::fee_rate")]
	pub fast: FeeRate,
	#[serde(with = "crate::serde_utils::fee_rate")]
	pub old_fast: FeeRate,
	#[serde(with = "crate::serde_utils::fee_rate")]
	pub regular: FeeRate,
	#[serde(with = "crate::serde_utils::fee_rate")]
	pub old_regular: FeeRate,
	#[serde(with = "crate::serde_utils::fee_rate")]
	pub slow: FeeRate,
	#[serde(with = "crate::serde_utils::fee_rate")]
	pub old_slow: FeeRate,
}
impl_slog_fee_estimator!(FeeRatesUpdated, DEBUG, "fee rates updated");
