use std::fmt;
use std::str::FromStr;

const BOARD: &'static str = "Board";
const REFRESH: &'static str = "Refresh";
const ARKOOR: &'static str = "ArkoorReceive";
const CHANGE: &'static str = "Change";
const LIGHTNING: &'static str = "LightningReceive";
const FEE: &'static str = "Fee";
const ROUND: &'static str = "Round";

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VtxoOrigin {
	Board,
	Refresh,
	ArkoorReceive,
	Change,
	LightningReceive,
	Fee,
	Round,
}

impl fmt::Display for VtxoOrigin {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}", self.as_str())
	}
}

impl FromStr for VtxoOrigin {
	type Err = anyhow::Error;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		match s {
			BOARD => Ok(VtxoOrigin::Board),
			REFRESH => Ok(VtxoOrigin::Refresh),
			ARKOOR => Ok(VtxoOrigin::ArkoorReceive),
			CHANGE => Ok(VtxoOrigin::Change),
			LIGHTNING => Ok(VtxoOrigin::LightningReceive),
			FEE => Ok(VtxoOrigin::Fee),
			ROUND => Ok(VtxoOrigin::Round),
			_ => bail!("Invalid VtxoOrigin: {}", s),
		}
	}
}

impl VtxoOrigin {
	pub fn as_str(&self) -> &str {
		match self {
			Self::Board => BOARD,
			Self::Refresh => REFRESH,
			Self::ArkoorReceive => ARKOOR,
			Self::Change => CHANGE,
			Self::LightningReceive => LIGHTNING,
			Self::Fee => FEE,
			Self::Round => ROUND,
		}
	}
}

#[cfg(test)]
mod test {
	use super::*;

	#[test]
	fn test_from_str_valid_variants() {
		assert_eq!(VtxoOrigin::from_str("Board").unwrap(), VtxoOrigin::Board);
		assert_eq!(
		VtxoOrigin::from_str("Refresh").unwrap(),
		VtxoOrigin::Refresh
	);
	assert_eq!(
		VtxoOrigin::from_str("ArkoorReceive").unwrap(),
		VtxoOrigin::ArkoorReceive
	);
	assert_eq!(VtxoOrigin::from_str("Change").unwrap(), VtxoOrigin::Change);
	assert_eq!(
		VtxoOrigin::from_str("LightningReceive").unwrap(),
		VtxoOrigin::LightningReceive
	);
	assert_eq!(VtxoOrigin::from_str("Fee").unwrap(), VtxoOrigin::Fee);
	assert_eq!(VtxoOrigin::from_str("Round").unwrap(), VtxoOrigin::Round);
	}

	#[test]
	fn test_from_str_invalid_variant() {
		let result = VtxoOrigin::from_str("InvalidVariant");
		assert!(result.is_err());
		assert_eq!(
			format!("{}", result.unwrap_err()),
			"Invalid VtxoOrigin: InvalidVariant"
		);
	}

	#[test]
	fn test_as_str() {
		assert_eq!(VtxoOrigin::Board.as_str(), "Board");
		assert_eq!(VtxoOrigin::Refresh.as_str(), "Refresh");
		assert_eq!(VtxoOrigin::ArkoorReceive.as_str(), "ArkoorReceive");
		assert_eq!(VtxoOrigin::Change.as_str(), "Change");
		assert_eq!(VtxoOrigin::LightningReceive.as_str(), "LightningReceive");
		assert_eq!(VtxoOrigin::Fee.as_str(), "Fee");
		assert_eq!(VtxoOrigin::Round.as_str(), "Round");
	}

	#[test]
	fn test_display_format_macro() {
		assert_eq!(format!("{}", VtxoOrigin::Board), "Board");
		assert_eq!(format!("{}", VtxoOrigin::Refresh), "Refresh");
		assert_eq!(format!("{}", VtxoOrigin::ArkoorReceive), "ArkoorReceive");
		assert_eq!(format!("{}", VtxoOrigin::Change), "Change");
		assert_eq!(format!("{}", VtxoOrigin::Fee), "Fee");
		assert_eq!(format!("{}", VtxoOrigin::Round), "Round");
		assert_eq!(
			format!("{}", VtxoOrigin::LightningReceive),
			"LightningReceive"
		);
	}
}
