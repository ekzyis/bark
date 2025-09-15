pub mod string {
	//! generic way to serialize a type using it's [fmt::Display] and [std::str::FromStr] impl

	use std::marker::PhantomData;
	use std::fmt;
	use std::str::FromStr;
	use serde::{de, Deserialize, Serializer, Deserializer};

	struct OwnedWrapper<T>(T);

	impl<'de, T> Deserialize<'de> for OwnedWrapper<T>
	where
		T: FromStr,
		T::Err: fmt::Display,
	{
		fn deserialize<D>(d: D) -> Result<Self, D::Error>
		where
			D: Deserializer<'de>,
		{
			struct Visitor<T>(PhantomData<T>);

			impl<'de, T> de::Visitor<'de> for Visitor<T>
			where
				T: FromStr,
				T::Err: fmt::Display,
			{
				type Value = OwnedWrapper<T>;

				fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
					f.write_str("a stringable object")
				}

				fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
					Ok(OwnedWrapper(T::from_str(s).map_err(serde::de::Error::custom)?))
				}
			}
			d.deserialize_str(Visitor(PhantomData))
		}
	}

	pub fn serialize<T, S>(v: &T, s: S) -> Result<S::Ok, S::Error>
	where
		T: fmt::Display,
		S: Serializer,
	{
		s.collect_str(v)
	}

	pub fn deserialize<'de, T, D>(d: D) -> Result<T, D::Error>
	where
		D: Deserializer<'de>,
		T: FromStr,
		T::Err: fmt::Display,
	{
		Ok(OwnedWrapper::deserialize(d)?.0)
	}
}