
use std::borrow::Borrow;
use std::fmt;
use std::error::Error as StdError;

use anyhow::Context;

use ark::VtxoId;


/// An error type to add context to anyhow to indicate any form
/// of incorrect user input.
pub struct BadArgument {
	context: Box<dyn fmt::Display + Send + Sync + 'static>,
}

impl BadArgument {
	pub fn new(context: impl fmt::Display + Send + Sync + 'static) -> BadArgument {
		BadArgument {
			context: Box::new(context),
		}
	}
}

impl fmt::Debug for BadArgument {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl fmt::Display for BadArgument {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "bad user input: {}", self.context)
	}
}

impl StdError for BadArgument {}

/// An error type to add context to anyhow to indicate any form
/// of incorrect user input.
pub struct NotFound {
	ids: Vec<String>,
	context: Box<dyn fmt::Display + Send + Sync + 'static>,
}

impl NotFound {
	pub fn new(
		ids: impl IntoIterator<Item = impl fmt::Display>,
		context: impl fmt::Display + Send + Sync + 'static,
	) -> NotFound {
		NotFound {
			ids: ids.into_iter().map(|i| i.to_string()).collect(),
			context: Box::new(context),
		}
	}

	pub fn identifiers(&self) -> &Vec<String> {
		&self.ids
	}
}

impl fmt::Debug for NotFound {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl fmt::Display for NotFound {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "not found: {}", self.context)
	}
}

impl StdError for NotFound {}

/// Indicate that this VTXO is (one of) the culprit(s) of an error response
///
/// This type can help the client figure out which VTXOs to exclude from further requests.
#[allow(unused)]
pub struct BadVtxos(Vec<VtxoId>);

impl BadVtxos {
	#[allow(unused)]
	pub fn new<V: Borrow<VtxoId>>(vtxos: impl IntoIterator<Item = V>) -> Self {
		Self(vtxos.into_iter().map(|v| *v.borrow()).collect())
	}
}

impl fmt::Debug for BadVtxos {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl fmt::Display for BadVtxos {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "bad vtxo: {:?}", self.0)
	}
}


/// Extension trait on [anyhow::Error] to retrieve our custom contexts
pub trait AnyhowErrorExt: Borrow<anyhow::Error> {
	/// Get the [BadArgument] context, if any
	fn as_badarg(&self) -> Option<&BadArgument> {
		self.borrow().downcast_ref::<BadArgument>()
	}

	/// Get the [NotFound] context, if any
	fn as_not_found(&self) -> Option<&NotFound> {
		self.borrow().downcast_ref::<NotFound>()
	}

	/// Get all [BadVtxo] contexts, if any
	fn bad_vtxos(&self) -> Option<Vec<VtxoId>> {
		self.borrow().downcast_ref::<BadVtxos>().map(|b| b.0.clone())
	}
}

impl AnyhowErrorExt for anyhow::Error {}


/// Return an [mod@anyhow] error tagged with [BadArgument].
macro_rules! badarg {
	($($arg:tt)*) => {
		Err($crate::anyhow::Error::from($crate::error::BadArgument::new(format!($($arg)*))))
	};
}
pub(crate) use badarg;

/// Return an [mod@anyhow] error tagged with [NotFound].
macro_rules! not_found {
	($ids:expr, $($arg:tt)*) => {
		Err($crate::anyhow::Error::from($crate::error::NotFound::new($ids, format!($($arg)*))))
	};
}
pub(crate) use not_found;


/// Extension trait for adding bark-server-specific error info.
pub trait ContextExt<T, E>: Context<T, E> {
	/// Tag an error with [BadArgument].
	fn badarg<C>(self, context: C) -> anyhow::Result<T>
		where C: fmt::Display + Send + Sync + 'static;

	/// Tag an error with [BadArgument].
	#[allow(unused)]
	fn with_badarg<C, F>(self, f: F) -> anyhow::Result<T>
	where
		C: fmt::Display + Send + Sync + 'static,
		F: FnOnce() -> C;

	/// Tag an error with [NotFound].
	fn not_found<I, V, C>(self, ids: V, context: C) -> anyhow::Result<T>
	where
		V: IntoIterator<Item = I>,
		I: fmt::Display,
		C: fmt::Display + Send + Sync + 'static;

	/// Tag an error with [NotFound].
	#[allow(unused)]
	fn with_not_found<I, V, C, F>(self, ids: V, f: F) -> anyhow::Result<T>
	where
		V: IntoIterator<Item = I>,
		I: fmt::Display,
		C: fmt::Display + Send + Sync + 'static,
		F: FnOnce() -> C;

	/// Tag an error with a [BadVtxos] context
	///
	/// Note that only the last such call will be retained.
	#[allow(unused)]
	fn bad_vtxo(self, vtxo: VtxoId) -> anyhow::Result<T>;

	/// Tag an error with a [BadVtxos] context
	///
	/// Note that only the last such call will be retained.
	#[allow(unused)]
	fn bad_vtxos(self, vtxos: impl IntoIterator<Item = VtxoId>) -> anyhow::Result<T>;
}

impl<R, T, E> ContextExt<T, E> for R
where
	R: Context<T, E>,
{
	fn badarg<C>(self, context: C) -> anyhow::Result<T>
	where
		C: fmt::Display + Send + Sync + 'static,
	{
		self.context(BadArgument::new(context))
	}

	fn with_badarg<C, F>(self, f: F) -> anyhow::Result<T>
	where
		C: fmt::Display + Send + Sync + 'static,
		F: FnOnce() -> C,
	{
		self.with_context(|| BadArgument::new(f()))
	}

	fn not_found<I, V, C>(self, ids: V, context: C) -> anyhow::Result<T>
	where
		V: IntoIterator<Item = I>,
		I: fmt::Display,
		C: fmt::Display + Send + Sync + 'static,
	{
		self.context(NotFound::new(ids, context))
	}

	fn with_not_found<I, V, C, F>(self, ids: V, f: F) -> anyhow::Result<T>
	where
		V: IntoIterator<Item = I>,
		I: fmt::Display,
		C: fmt::Display + Send + Sync + 'static,
		F: FnOnce() -> C,
	{
		self.with_context(|| NotFound::new(ids, f()))
	}

	fn bad_vtxo(self, vtxo: VtxoId) -> anyhow::Result<T> {
		self.context(BadVtxos::new([vtxo]))
	}

	fn bad_vtxos(self, vtxos: impl IntoIterator<Item = VtxoId>) -> anyhow::Result<T> {
		self.context(BadVtxos::new(vtxos))
	}
}

#[cfg(test)]
mod test {
	use std::str::FromStr;
	use super::*;

	struct TestError;
	impl fmt::Debug for TestError {
		fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
			write!(f, "TestErrorDebug")
		}
	}
	impl fmt::Display for TestError {
		fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
			write!(f, "TestErrorDisplay")
		}
	}
	impl StdError for TestError {}

	#[test]
	fn error_downcast() {
		let e = Result::<(), _>::Err(TestError)
			.context("inner_context")
			.badarg("badarg1_context")
			.badarg("badarg2_context")
			.context("outer_context")
			.unwrap_err();
		let b = e.downcast_ref::<BadArgument>().unwrap();
		assert_eq!(format!("{}", b), "bad user input: badarg2_context");
		assert_eq!(format!("{:?}", b), "bad user input: badarg2_context");
		assert_eq!(format!("{:#}", b), "bad user input: badarg2_context");

		let r: anyhow::Result<()> = badarg!("badarg")
			.context("inner_context")
			.context("outer_context");
		let e = r.unwrap_err();
		let b = e.downcast_ref::<BadArgument>().unwrap();
		assert_eq!(format!("{}", b), "bad user input: badarg");
		assert_eq!(format!("{:?}", b), "bad user input: badarg");

		// both
		let e = Result::<(), _>::Err(TestError)
			.context("inner_context")
			.badarg("badarg_context")
			.context("middle_context")
			.not_found([42], "notfound_context")
			.context("outer_context")
			.unwrap_err();
		let _ = e.downcast_ref::<BadArgument>().unwrap();
		let nf = e.downcast_ref::<NotFound>().unwrap();
		assert_eq!(nf.identifiers(), &vec!["42".to_owned()])
	}

	#[test]
	fn print_format() {
		let e = Result::<(), _>::Err(TestError)
			.context("inner_context")
			.badarg("badarg_context")
			.context("outer_context")
			.unwrap_err();

		let display = format!("{}", e);
		assert_eq!(display, "outer_context");

		let debug = format!("{:?}", e);
		assert!(debug.starts_with(
			"outer_context\n\nCaused by:\n    0: bad user input: badarg_context\n    \
				1: inner_context\n    2: TestErrorDisplay",
		), "actual: {}", debug);
	}

	#[test]
	fn multiple_bad_vtxos() {
		let v1 = VtxoId::from_str("0000000000000000000000000000000000000000000000000000000000000001:1").unwrap();
		let v2 = VtxoId::from_str("0000000000000000000000000000000000000000000000000000000000000002:2").unwrap();

		let e = Result::<(), _>::Err(TestError)
			.context("inner_context")
			.badarg("badarg_context")
			.bad_vtxo(v1)
			.context("outer_context")
			.bad_vtxo(v2)
			.unwrap_err();

		// so this is where it goes wrong and we don't have a way to access both contexts
		// https://github.com/dtolnay/anyhow/issues/434 would fix this
		let bad_vtxos = e.bad_vtxos().unwrap();
		assert_eq!(bad_vtxos, vec![v2]);
	}

	#[test]
	fn macros() {
		let _: anyhow::Result<()> = badarg!("bla: {}", 15);
		let _: anyhow::Result<()> = not_found!([12], "bla: {}", 15);
	}
}
