
use ark_testing::{btc, TestContext};
use bark_rest_client::apis::{Error, exits_api, wallet_api};
use bark_rest_client::models::{
	ExitStartRequest, ImportVtxoRequest, RefreshRequest, SendRequest,
};

/// Assert that the result is a REST error with the expected HTTP status code.
fn assert_status<T>(result: Result<T, Error<impl std::fmt::Debug>>, expected: u16, msg: &str) {
	let err = result.err().expect(msg);
	match &err {
		Error::ResponseError(resp) => {
			assert_eq!(resp.status.as_u16(), expected, "{msg}: expected {expected}, got {}", resp.status);
		}
		other => panic!("{msg}: expected ResponseError, got {other}"),
	}
}

/// `POST /wallet/refresh/vtxos` with an empty vtxos array should return 400.
#[tokio::test]
async fn refresh_empty_vtxo_ids() {
	let ctx = TestContext::new("barkd/refresh_empty_vtxo_ids").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let config = barkd.client_config();
	let result = wallet_api::refresh_vtxos(&config, RefreshRequest {
		vtxos: vec![],
	}).await;
	assert_status(result, 400, "refresh with empty vtxos should return 400");
}

/// `POST /wallet/send` with a garbage destination should return 400.
#[tokio::test]
async fn send_invalid_destination() {
	let ctx = TestContext::new("barkd/send_invalid_destination").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let config = barkd.client_config();
	let result = wallet_api::send(&config, SendRequest {
		destination: "not-a-valid-address".to_string(),
		amount_sat: Some(10_000),
		comment: None,
	}).await;
	assert_status(result, 400, "send to invalid destination should return 400");
}

/// `POST /wallet/import-vtxo` with invalid hex should return 400.
#[tokio::test]
async fn import_invalid_hex() {
	let ctx = TestContext::new("barkd/import_invalid_hex").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let config = barkd.client_config();
	let result = wallet_api::import_vtxo(&config, ImportVtxoRequest {
		vtxos: vec!["zzzz_not_hex".to_string()],
	}).await;
	assert_status(result, 400, "import with invalid hex should return 400");
}

/// `POST /exits/start/vtxos` with an empty vtxos array should return 400.
#[tokio::test]
async fn exit_start_empty_vtxo_ids() {
	let ctx = TestContext::new("barkd/exit_start_empty_vtxo_ids").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let config = barkd.client_config();
	let result = exits_api::exit_start_vtxos(&config, ExitStartRequest {
		vtxos: vec![],
	}).await;
	assert_status(result, 400, "exit_start with empty vtxos should return 400");
}

/// `GET /exits/status/{vtxo_id}` with an unknown VTXO ID should return 404.
#[tokio::test]
async fn exit_status_unknown_vtxo() {
	let ctx = TestContext::new("barkd/exit_status_unknown_vtxo").await;

	let srv = ctx.new_captaind_with_funds("server", None, btc(10)).await;
	let barkd = ctx.new_barkd("barkd1", &srv).await;

	let config = barkd.client_config();
	let fake_vtxo_id = "0000000000000000000000000000000000000000000000000000000000000000:0";
	let result = exits_api::get_exit_status_by_vtxo_id(
		&config, fake_vtxo_id, None, None,
	).await;
	assert_status(result, 404, "status for unknown VTXO should return 404");
}
