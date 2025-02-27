
use std::fmt;
use std::str::FromStr;
use serde::{de, Deserialize, Deserializer, Serializer};

pub mod string {
}

pub mod uri {
	use super::*;

	use tonic::transport::Uri;

	pub fn serialize<S>(uri: &Option<Uri>, serializer: S) -> Result<S::Ok, S::Error>
	where
		S: Serializer,
	{
		match uri {
			Some(u) => serializer.serialize_str(u.to_string().as_str()),
			None => serializer.serialize_none(),
		}
	}

	pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Uri>, D::Error>
	where
		D: Deserializer<'de>,
	{
		let opt_str: Option<String> = Option::deserialize(deserializer)?;
		match opt_str {
			Some(s) => s.parse::<Uri>().map(Some).map_err(serde::de::Error::custom),
			None => Ok(None),
		}
	}
}

pub mod duration {
	use super::*;

	use std::time::Duration;

	pub fn serialize<S: Serializer>(duration: &Duration, s: S) -> Result<S::Ok, S::Error> {
		s.collect_str(&humantime::format_duration(*duration))
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
		let s = String::deserialize(d)?;
		humantime::parse_duration(&s).map_err(serde::de::Error::custom)
	}
}

pub mod fee_rate {
	use super::*;

	use bitcoin::FeeRate;

	pub fn serialize<S: Serializer>(fee_rate: &FeeRate, s: S) -> Result<S::Ok, S::Error> {
		let sat_per_kwu = fee_rate.to_sat_per_kwu();
		s.collect_str(&format_args!("{}sat/kwu", sat_per_kwu))
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<FeeRate, D::Error> {
		let ret = String::deserialize(d)?;
		if let Some(stripped) = ret.strip_suffix("sat/vb") {
			if let Ok(number) = stripped.trim().parse::<u64>() {
				let fr = FeeRate::from_sat_per_vb(number);
				if fr.is_some() {
					return Ok(fr.unwrap());
				}
			}
		} else if let Some(stripped) = ret.strip_suffix("sat/kwu") {
			if let Ok(number) = stripped.trim().parse::<u64>() {
				return Ok(FeeRate::from_sat_per_kwu(number));
			}
		}

		Err(serde::de::Error::custom("Failed to parse FeeRate in sat/kwu or sat/vb"))
	}
}
