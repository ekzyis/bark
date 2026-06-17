
/// Generates inter-lightning-node and intra-ark runner functions for a
/// **receive** test.
///
/// The test body must be an `async fn` with signature:
///
/// ```ignore
/// async fn my_test(ctx: &TestContext, lightning: &LightningPaymentSetup, srv: &Captaind, pay: impl AsyncFn(String))
/// ```
///
/// The macro produces a module with two `#[tokio::test]` functions:
///
/// - `external` — inter-lightning-node: an external lightningd pays the invoice.
/// - `intra` — intra-ark: a second bark on the same server pays the invoice.
///
/// An optional config closure can be passed to customize the server:
///
/// ```ignore
/// lightning_test!(my_test, |cfg| {
///     cfg.invoice_check_interval = Duration::from_secs(1);
/// });
/// ```
#[macro_export]
macro_rules! lightning_test {
	($test_fn:ident) => {
		$crate::lightning_test!($test_fn, |_cfg| {});
	};
	($test_fn:ident, |$cfg:ident| $cfg_body:block) => {
		mod $test_fn {
			use super::*;

			#[tokio::test]
			async fn external() {
				let ctx = TestContext::new(
					concat!("lightningd/external_", stringify!($test_fn)),
				).await;
				let lightning = ctx.new_lightning_setup("lightningd").await;
				let srv = ctx.captaind("server").lightningd(&lightning.internal).cfg(|$cfg| $cfg_body).create().await;
				ctx.fund_captaind(&srv, btc(10)).await;

				let pay = async |invoice: String| {
					lightning.external.pay_bolt11(invoice).await;
				};

				super::$test_fn(&ctx, &lightning, &srv, pay).await;
			}

			#[tokio::test]
			async fn intra() {
				let ctx = TestContext::new(
					concat!("lightningd/intra_", stringify!($test_fn)),
				).await;
				let lightning = ctx.new_lightning_setup("lightningd").await;
				let srv = ctx.captaind("server").lightningd(&lightning.internal).cfg(|$cfg| $cfg_body).create().await;
				ctx.fund_captaind(&srv, btc(10)).await;

				let bark_sender = Arc::new(
					ctx.bark("sender", &srv).funded(btc(5)).create().await,
				);
				bark_sender.board_and_confirm_and_register(&ctx, btc(3)).await;

				// Serialize pays from the same daemon. Tests that call `pay`
				// inside `tokio::join!` would otherwise have two concurrent
				// `pay_lightning_wait` calls hit overlapping VTXO locks on
				// the sender. The CLI was implicitly serialized by SQLite's
				// file lock; the daemon is not, so we add an explicit mutex.
				let pay_lock = Arc::new(tokio::sync::Mutex::new(()));
				let pay = {
					let bark_sender = bark_sender.clone();
					let pay_lock = pay_lock.clone();
					async move |invoice: String| {
						let _guard = pay_lock.lock().await;
						// The test body may mine blocks (e.g. board confirmations
						// for the receiver) after the sender was set up. The
						// sender daemon's background sync lags, so its tip can be
						// stale at pay time and the server rejects the payment
						// ("requested expiry is too low"). Force the sender's
						// chain tip current before paying — this is payment-source
						// setup, not the receiver behaviour under test.
						bark_sender.sync().await;
						bark_sender.pay_lightning_wait(invoice, None).await;
					}
				};

				super::$test_fn(&ctx, &lightning, &srv, pay).await;
			}
		}
	};
}
