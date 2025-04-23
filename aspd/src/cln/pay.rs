use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Error};
use bitcoin::Amount;
use bitcoin::hashes::{sha256, Hash};
use bitcoin::hex::DisplayHex;
use chrono::{DateTime, Utc};
use http::Uri;
use lightning_invoice::Bolt11Invoice;
use tokio::sync::{broadcast, RwLock};
use tokio::sync::broadcast::Receiver;
use tokio::time;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;

use ark::lightning::SignedBolt11Payment;
use bitcoin_ext::AmountExt;
use cln_rpc::listpays_pays::ListpaysPaysStatus;
use cln_rpc::listsendpays_payments::ListsendpaysPaymentsStatus;
use cln_rpc::listsendpays_request::ListsendpaysIndex;
use cln_rpc::node_client::NodeClient;

use crate::cln::{ClnApp, ClnGrpcClient, ClnInstance};
use crate::{database, App};
use crate::database::model::{LightningIndexes, LightningInvoicePaymentAttempt, LightningInvoicePaymentStatus};
use crate::system::RuntimeManager;

pub async fn payment_integration(
	app: Arc<App>,
	lightning_node_uri: &Uri,
	cln_instance: ClnInstance,
) -> anyhow::Result<()> {
	let ln_payment_ixs = match app.db.get_lightning_payment_indexes(cln_instance.id).await {
		Ok(Some(indexes)) => indexes,
		Ok(None) => LightningIndexes { created_index: 0, updated_index: 0 },
		Err(e) => {
			bail!("Failed to fetch payment indexes for node with uri {}: {}",
				lightning_node_uri, e,
			);
		}
	};

	info!("Start managing payments for node with uri {} with created_index={}, updated_index={}",
		lightning_node_uri, ln_payment_ixs.created_index, ln_payment_ixs.updated_index,
	);

	let payments_manager = PaymentsManager {
		db: app.db.clone(),
		lightning_node_id: cln_instance.id.clone(),
		rtmgr: app.rtmgr.clone(),
		client: cln_instance.client.clone().unwrap(),
		created_index: ln_payment_ixs.created_index,
		updated_index: ln_payment_ixs.updated_index,
		check_interval: app.config.invoice_check_interval,
		check_base_delay: app.config.invoice_check_base_delay,
		check_max_delay: app.config.invoice_check_max_delay,
	};

	let tx = match app.lightning_payment_updated_tx.clone() {
		Some(tx) => tx.clone(),
		None => {
			bail!("Missing lightning payment update broadcast channel with uri {}",
				lightning_node_uri,
			);
		}
	};

	match payments_manager.run(&tx).await {
		Ok(_) => {
			info!("PaymentsManager processor exited normally with uri {}", lightning_node_uri);
		}
		Err(e) => {
			bail!("PaymentsManager processor error with uri {}: {}", lightning_node_uri, e)
		}
	}

	Ok(())
}


/// Calls the pay-command over gRPC.
/// If the payment completes successfully it will return the pre-image
/// Otherwise, an error will be returned
async fn call_pay_bolt11(
	grpc_client: &mut ClnGrpcClient,
	invoice: &Bolt11Invoice,
	amount: Option<Amount>,
) -> anyhow::Result<Vec<u8>> {
	if invoice.amount_milli_satoshis().is_some() && amount.is_some() {
		bail!("The invoice has an amount encoced. Drop the user-amount");
	}
	if invoice.amount_milli_satoshis().is_none() && amount.is_none() {
		bail!("Amount not encoded in invoice nor provided by user. Try providing a user-amount")
	}

	// Call the pay command
	let pay_response = grpc_client.pay(cln_rpc::PayRequest {
		bolt11: invoice.to_string(),
		label: None,
		maxfee: None,
		maxfeepercent: None,
		retry_for: None,
		maxdelay: None,
		amount_msat: {
			if invoice.amount_milli_satoshis().is_none() {
				Some(amount.unwrap().into())
			} else {
				None
			}
		},
		description: None,
		exemptfee: None,
		riskfactor: None,
		exclude: vec![],
		localinvreqid: None,
		partial_msat: None,
	}).await?.into_inner();

	let status_name = pay_response.status().as_str_name();
	let payment_preimage = pay_response.payment_preimage;
	if payment_preimage.len() > 0 {
		Ok(payment_preimage)
	} else {
		bail!("Pay returned with status {}", status_name)
	}
}


/// Pays a bolt-11 invoice and returns the pre-image
///
/// This method is also more clever than calling the grpc-method.
/// We might be able to recover from a short connection-break or time-outs
/// from Core Lightning.
pub async fn pay_bolt11(
	db: database::Db,
	cln_app: Arc<RwLock<ClnApp>>,
	payment: SignedBolt11Payment,
	payment_updated_rx: Receiver<sha256::Hash>,
) -> anyhow::Result<Vec<u8>> {
	trace!("pay bolt11 payment initiated");

	let invoice = payment.payment.invoice;
	if invoice.check_signature().is_err() {
		bail!("Invalid signature in Bolt-11 invoice");
	}

	let highest_priority_node: Option<ClnInstance> = {
		trace!("Finding the highest priority CLN to pay bolt11 invoice.");
		let cln_app = cln_app.read().await;
		cln_app.get_highest_priority()
	};

	if highest_priority_node.is_none() {
		bail!("Couldn't find an active lightning network node")
	}

	let amount = if invoice.amount_milli_satoshis().is_none() {
		Some(payment.payment.payment_amount)
	} else {
		None
	};

	let cln_instance = highest_priority_node.unwrap();
	debug!("Selected lightning node {} for bolt11 payment with payment hash {} and amount {:#?}",
		cln_instance.public_key,
		invoice.payment_hash(),
		amount,
	);

	let requested_amount_msat = if invoice.amount_milli_satoshis().is_none() {
		payment.payment.payment_amount.to_msat() as i64
	} else {
		invoice.amount_milli_satoshis().unwrap() as i64
	};
	db.store_lightning_invoice_requested(cln_instance.id, invoice.clone(), requested_amount_msat).await?;

	// Call pay over GRPC
	// If it returns a pre-image we know the call succeeded,
	//  however we ignore the response because it should get processed by the maintenance task.
	// This method might fail even if the payment will succeed
	// (grpc-connection problems or time-outs).
	// We keep the error-around but will verify if the payment actually failed.
	info!("Bolt11 invoice payment of {:?} sent to CLN: {}", amount, invoice);
	let mut cln_client = cln_instance.client.unwrap().clone();
	let pay_bolt11_err = match call_pay_bolt11(&mut cln_client, &invoice, amount).await {
		Ok(preimage) => {
			info!("Done, preimage: {} for invoice {}", preimage.as_hex(), invoice);
			None
		},
		Err(err) => {
			warn!("Pay returned with error: {:?}", err);
			Some(err)
		}
	};

	debug!("Bolt11 invoice payment rpc returned, waiting for maintenance task CLN updates...");
	wait_for_payment_status_update(db, payment_updated_rx, &invoice, pay_bolt11_err).await
}

pub async fn wait_for_payment_status_update(
	db: database::Db,
	mut payment_updated_rx: Receiver<sha256::Hash>,
	invoice: &Bolt11Invoice,
	pay_bolt11_err: Option<Error>,
) -> anyhow::Result<Vec<u8>> {
	let payment_hash = *invoice.payment_hash();

	let timeout = time::sleep(Duration::from_secs(60));
	tokio::pin!(timeout);

	loop {
		let mut should_poll = false;

		tokio::select! {
			// Regular polling every 60 seconds
			_ = &mut timeout => {
				trace!("60-second timeout reached, polling");
				should_poll = true;
				// reset 60s timer
				timeout.as_mut().reset(Instant::now() + Duration::from_secs(60));
			}
			// Trigger received on channel
			rcv = payment_updated_rx.recv() => {
				match rcv {
					Ok(hash) => {
						if hash == payment_hash {
							trace!("Received relevant payment update trigger");
							should_poll = true;
						} else {
							trace!("Received payment update for unrelated hash");
						}
					},
					Err(broadcast::error::RecvError::Lagged(n)) => {
						trace!("Missed {} payment updates", n);
					},
					Err(broadcast::error::RecvError::Closed) => {
						warn!("Payment update channel closed");
					},
				}
			}
		}

		if !should_poll {
			continue;
		}

		let invoice = db.get_lightning_invoice_by_payment_hash(payment_hash).await?;

		// In both cases, check payment status
		trace!("Bolt11 invoice payment status {} for invoice {}",
			invoice.payment_status, invoice.invoice,
		);

		match invoice.payment_status {
			LightningInvoicePaymentStatus::Succeeded => {
				let preimage = invoice.preimage.expect("preimage on succeed");
				debug!("Done, preimage: {} for invoice {}", preimage.as_hex(), invoice.invoice);
				return Ok(preimage);
			},
			LightningInvoicePaymentStatus::Failed => {
				if pay_bolt11_err.is_some() {
					return Err(pay_bolt11_err.unwrap())
				}

				return Err(Error::msg("Payment failed"));
			},
			LightningInvoicePaymentStatus::Requested |
			LightningInvoicePaymentStatus::Submitted => {
				// Continue loop, wait for next trigger or timeout
			}
		}
	}
}

#[derive(Clone)]
pub struct PaymentsManager {
	pub lightning_node_id: i64,
	pub db: database::Db,
	pub rtmgr: RuntimeManager,
	pub client: NodeClient<Channel>,
	pub updated_index: u64,
	pub created_index: u64,
	pub check_interval: Duration,
	pub check_base_delay: Duration,
	pub check_max_delay: Duration,
}

impl PaymentsManager {
	pub async fn run(self, tx: &broadcast::Sender<sha256::Hash>) -> anyhow::Result<()> {
		let cancel_token = CancellationToken::new();
		let rtmgr = self.rtmgr.clone();
		let cancel_clnl = cancel_token.clone();
		let cancel_il = cancel_token.clone();

		let jhclnl = tokio::spawn({
			let payments_manager = self.clone();
			let sender = tx.clone();
			async move {
				tokio::select! {
					res = cln_payments_subscriptions(payments_manager, sender,
						self.created_index, self.updated_index,
					) => {
						cancel_clnl.cancel();
						res
					},
					_ = rtmgr.shutdown_signal() => Ok(()),
					_ = cancel_clnl.cancelled() => Ok(()),
				}
			}
		});

		let rtmgr = self.rtmgr.clone();
		let jhil = tokio::spawn({
			let payments_manager = self.clone();
			let sender = tx.clone();
			async move {
				tokio::select! {
					res = invoice_verification(payments_manager, sender) => {
						cancel_il.cancel();
						res
					},
					_ = rtmgr.shutdown_signal() => Ok(()),
					_ = cancel_il.cancelled() => Ok(()),
				}
			}
		});

		let (clnl_res, il_res) = futures::future::join(jhclnl, jhil).await;
		clnl_res.context("CLN Payment Subscription")?.as_ref().map_err(|e| {
			error!("CLN Payment Subscription failed: {:?}", e);
			anyhow!(e.to_string())
		})?;
		il_res.context("Invoice Verification")?.as_ref().map_err(|e| {
			error!("Invoice Verification failed: {:?}", e);
			anyhow!(e.to_string())
		})?;

		Ok(())
	}
}

async fn cln_payments_subscriptions(
	payments_manager: PaymentsManager,
	sender: broadcast::Sender<sha256::Hash>,
	created_index: u64,
	updated_index: u64,
) -> anyhow::Result<()> {
	let mut next_created_index = if created_index == 0 { 0 } else { created_index + 1 };
	let mut next_updated_index = if updated_index == 0 { 0 } else { updated_index + 1 };
	let client = payments_manager.client.clone();
	let lightning_node_id = payments_manager.lightning_node_id.clone();
	let db = payments_manager.db.clone();

	loop {
		let mut created_client = client.clone();
		let created_request = cln_rpc::WaitRequest {
			subsystem: cln_rpc::wait_request::WaitSubsystem::Sendpays as i32,
			indexname: cln_rpc::wait_request::WaitIndexname::Created as i32,
			nextvalue: next_created_index,
		};

		trace!("Waiting for created index {} for node {}", next_created_index, lightning_node_id);

		let mut updated_client = client.clone();
		let updated_request = cln_rpc::WaitRequest {
			subsystem: cln_rpc::wait_request::WaitSubsystem::Sendpays as i32,
			indexname: cln_rpc::wait_request::WaitIndexname::Updated as i32,
			nextvalue: next_updated_index,
		};

		trace!("Waiting for updated index {} for node {}", next_updated_index, lightning_node_id);

		// both waits in a select because we don't want concurrent processing of the same payment.
		tokio::select! {
			created_result = created_client.wait(created_request.clone()) => {
				match created_result {
					Ok(_) => {
						// We know that at least one item was created
						// We query them all and update them
						next_created_index = process_sendpay(
							db.clone(),
							lightning_node_id,
							&mut created_client,
							ListsendpaysIndex::Created,
							next_created_index,
							&sender,
						).await.map_err(|e| {
							error!("process_sendpay (create) failed: {:?}", e);
							e
						})? + 1;
					}
					Err(e) => {
						trace!("Error in wait sendpay created: {:?}", e);
						bail!("Wait error (created): {:?}", e)
					}
				}
			}
			updated_result = updated_client.wait(updated_request.clone()) => {
				match updated_result {
					Ok(_) => {
						next_updated_index = process_sendpay(
							db.clone(),
							lightning_node_id,
							&mut updated_client,
							ListsendpaysIndex::Updated,
							next_updated_index,
							&sender,
						).await.map_err(|e| {
							error!("process_sendpay (update) failed: {:?}", e);
							e
						})? + 1;
					}
					Err(e) => {
						trace!("Error in wait sendpay updated: {:?}", e);
						bail!("Wait error (updated): {:?}", e)
					}
				}
			}
		}
	}
}

async fn invoice_verification(
	payments_manager: PaymentsManager,
	sender: broadcast::Sender<sha256::Hash>,
) -> anyhow::Result<()> {
	let mut retry_interval = tokio::time::interval(payments_manager.check_interval);
	let mut invoice_next_check_at: HashMap<i64, (u8, DateTime<Utc>)> = HashMap::new();
	let mut client = payments_manager.client.clone();
	let lightning_node_id = payments_manager.lightning_node_id.clone();
	let db = payments_manager.db.clone();

	// There is an implied trust in CLN to eventually fail/succeed all payment attempts.
	//  So we are not adding some kind of payment deadline.
	loop {
		trace!("Invoice Verification with check interval {:#?}", payments_manager.check_interval);
		_ = retry_interval.tick().await;

		let mut next_checks: HashMap<i64, LightningInvoicePaymentAttempt> = HashMap::new();

		let open_attempts = db.get_open_lightning_invoice_payment_attempts(lightning_node_id).await?;
		for open_attempt in open_attempts {
			next_checks.insert(open_attempt.lightning_invoice_id, open_attempt);
		}

		let mismatching_attempts = db.get_mismatching_lightning_invoice_payment_attempts(lightning_node_id).await?;
		for mismatching_attempt in mismatching_attempts {
			next_checks.insert(mismatching_attempt.lightning_invoice_id, mismatching_attempt);
		}

		for lipa in next_checks.values() {
			if lipa.created_at > Utc::now() - chrono::Duration::seconds(2) {
				trace!("Lightning invoice ({}): Skipping since it was just created.",
					lipa.lightning_invoice_id,
				);

				continue;
			}

			let next_check = invoice_next_check_at.get(&lipa.lightning_invoice_id);
			if next_check.is_some() && next_check.unwrap().1 > Utc::now() {
				trace!("Lightning invoice ({}): Skipping since it was checked recently.",
					lipa.lightning_invoice_id,
				);

				continue;
			}

			let li = db.get_lightning_invoice_by_id(lipa.lightning_invoice_id).await?;
			debug!("Lightning invoice ({}): with payment hash {} is being verified.",
				li.lightning_invoice_id, li.payment_hash,
			);

			let mut updated = false;

			let req = cln_rpc::ListpaysRequest {
				bolt11: None,
				payment_hash: Some(li.payment_hash.as_byte_array().to_vec()),
				status: None,
				index: None,
				limit: None,
				start: None,
			};
			let listpays_response = client
				.list_pays(req).await
				.context("Could not fetch cln payments")?
				.into_inner();
			if listpays_response.pays.is_empty() {
				match lipa.status {
					LightningInvoicePaymentStatus::Succeeded => {
						error!("Lightning invoice ({}): Payment attempt flagged succeeded when it cannot be found in CLN for payment hash {}",
							li.lightning_invoice_id, li.payment_hash,
						);
					}
					LightningInvoicePaymentStatus::Failed => {
						error!("Lightning invoice ({}): Payment attempt flagged failed when it cannot be found in CLN for payment hash {}",
							li.lightning_invoice_id, li.payment_hash,
						);
					}
					LightningInvoicePaymentStatus::Requested |
					LightningInvoicePaymentStatus::Submitted => {
						db.store_lightning_invoice_payment_attempt_status(
							lipa.lightning_invoice_payment_attempt_id,
							LightningInvoicePaymentStatus::Failed,
							None,
							lipa.updated_at,
						).await?;

						updated = true;
					}
				}

				match li.payment_status {
					LightningInvoicePaymentStatus::Failed => {},
					LightningInvoicePaymentStatus::Succeeded => {
						error!("Lightning invoice ({}): Payment succeeded but nothing found in CLN for payment hash {}",
							li.lightning_invoice_id, li.payment_hash,
						);
					},
					LightningInvoicePaymentStatus::Requested |
					LightningInvoicePaymentStatus::Submitted => {
						db.store_lightning_invoice_status(
							li.lightning_invoice_id,
							LightningInvoicePaymentStatus::Failed,
							None,
							None,
							li.updated_at,
						).await?;

						updated = true;
					}
				};
			}

			for pay in listpays_response.pays {
				let desired_status = match pay.status() {
					ListpaysPaysStatus::Pending => {
						LightningInvoicePaymentStatus::Submitted
					},
					ListpaysPaysStatus::Complete => {
						if pay.preimage.is_none() {
							error!("Lightning invoice ({}): Payment completed but no preimage specified for payment hash {}",
								li.lightning_invoice_id, li.payment_hash,
							);
							LightningInvoicePaymentStatus::Submitted
						} else {
							LightningInvoicePaymentStatus::Succeeded
						}
					},
					ListpaysPaysStatus::Failed => {
						LightningInvoicePaymentStatus::Failed
					}
				};

				let error_string = match pay.erroronion {
					Some(bytes) => match String::from_utf8(bytes) {
						Ok(s) => Some(s),
						Err(e) => {
							error!("Lightning invoice ({}): Error while decoding send pay error onion: {:#?}",
								li.lightning_invoice_id, e,
							);
							Some("Couldn't decode".to_string())
						},
					},
					None => None,
				};

				if lipa.status != desired_status {
					if lipa.status.is_final() {
						error!("Lightning invoice ({}): payment attempt flagged {} when it actually {} for payment hash {}",
							li.lightning_invoice_id, lipa.status, desired_status, li.payment_hash,
						);
					} else {
						db.store_lightning_invoice_payment_attempt_status(
							lipa.lightning_invoice_payment_attempt_id,
							desired_status,
							error_string,
							lipa.updated_at,
						).await?;

						updated = true;
					}
				}

				if li.payment_status != desired_status {
					if li.payment_status.is_final() {
						error!("Lightning invoice ({}): flagged {} when it actually {} for payment hash {}.",
							li.lightning_invoice_id, li.payment_status, desired_status, li.payment_hash,
						);
					} else {
						let payment_amount_msat = if pay.amount_sent_msat.is_some() {
							Some(pay.amount_sent_msat.unwrap().msat as i64)
						} else {
							None
						};
						db.store_lightning_invoice_status(
							li.lightning_invoice_id,
							desired_status,
							pay.preimage,
							payment_amount_msat,
							li.updated_at,
						).await?;

						updated = true;
					}
				}
			}

			if updated {
				trace!("Lightning invoice ({}): status updated for payment hash {}.",
					li.lightning_invoice_id, li.payment_hash,
				);

				sender.send(li.payment_hash)?;
			}

			update_next_check(
				li.lightning_invoice_id,
				payments_manager.check_base_delay,
				payments_manager.check_max_delay,
				&mut invoice_next_check_at,
			)
		}
	}
}

fn update_next_check(
	lightning_invoice_id: i64,
	check_base_delay: Duration,
	check_max_delay: Duration,
	next_check_cache: &mut HashMap<i64, (u8, DateTime<Utc>)>,
) {
	let (mut attempts, _) = next_check_cache
		.get(&lightning_invoice_id)
		.cloned()
		.unwrap_or((0, Utc::now()));
	attempts += 1;
	// Calculate delay: grows with each attempt
	// e.g. base 10 seconds, doubling each time, capped to a max delay
	let base_delay_secs = check_base_delay.as_secs();
	let max_delay_secs = check_max_delay.as_secs();
	let delay_secs = (base_delay_secs * 2u64.pow(attempts as u32 - 1)).min(max_delay_secs);

	let next_check = Utc::now() + Duration::from_secs(delay_secs);

	next_check_cache.insert(lightning_invoice_id, (attempts, next_check));

	trace!("Lightning invoice ({}): Check {} done, updated next check to {}.",
		lightning_invoice_id, attempts, next_check,
	);
}

async fn process_sendpay(
	db: database::Db,
	lightning_node_id: i64,
	client: &mut ClnGrpcClient,
	kind: ListsendpaysIndex,
	start_index: u64,
	tx: &broadcast::Sender<sha256::Hash>
)-> anyhow::Result<u64> {
	let label = match kind {
		ListsendpaysIndex::Created => "created",
		ListsendpaysIndex::Updated => "updated",
	};

	trace!("Processing lightning payment ({}) with start index {} for node {}",
		label, start_index, lightning_node_id,
	);

	let listsendpaysrequest = cln_rpc::ListsendpaysRequest {
		bolt11: None,
		payment_hash: None,
		status: None,
		index: Some(kind as i32),
		start: Some(start_index),
		limit: None
	};

	let mut max_index = start_index;

	let updates = client.list_send_pays(listsendpaysrequest).await?.into_inner();
	for update in updates.payments {
		let updated_index = update.updated_index();
		if max_index < updated_index {
			max_index = updated_index;
		}

		let payment_hash = sha256::Hash::from_slice(update.payment_hash.as_slice())
			.expect("payment hash must be 32 bytes");

		let olipa = db.get_open_lightning_invoice_payment_attempt(payment_hash).await?;
		if olipa.is_none() {
			trace!("Payment hash couldn't be found for an open invoice (ignoring).");
			continue;
		}

		let olipa = olipa.unwrap();
		let mut updated = false;

		match update.status() {
			ListsendpaysPaymentsStatus::Pending => {
				if olipa.status == LightningInvoicePaymentStatus::Requested {
					debug!("Lightning payment's first update received from CLN since requesting for payment hash {}.",
						payment_hash,
					);

					let ok = verify_and_update_invoice(
						&db, updated_index, payment_hash, None, None, None, &olipa,
						LightningInvoicePaymentStatus::Submitted,
					).await?;
					if !ok {
						continue
					}

					updated = true;
				}
			}
			ListsendpaysPaymentsStatus::Failed => {
				debug!("Lightning payment failed for payment hash {}.",
					payment_hash,
				);

				let error_string = match update.erroronion {
					Some(bytes) => match String::from_utf8(bytes) {
						Ok(s) => Some(s),
						Err(e) => {
							error!("Error while decoding send pay error onion: {e:?}");
							Some("Couldn't decode".to_string())
						},
					},
					None => None,
				};

				let ok = verify_and_update_invoice(
					&db, updated_index, payment_hash, error_string, None, None, &olipa,
					LightningInvoicePaymentStatus::Failed,
				).await?;
				if !ok {
					continue
				}

				updated = true;
			}
			ListsendpaysPaymentsStatus::Complete => {
				debug!("Lightning payment succeeded for payment hash {}.",
					payment_hash,
				);

				let payment_amount_msat = if update.amount_sent_msat.is_some() {
					Some(update.amount_sent_msat.unwrap().msat as i64)
				} else {
					None
				};
				let ok = verify_and_update_invoice(
					&db, updated_index, payment_hash, None, update.payment_preimage, payment_amount_msat, &olipa,
					LightningInvoicePaymentStatus::Succeeded,
				).await?;
				if !ok {
					continue
				}

				updated = true;
			}
		}

		if updated {
			tx.send(sha256::Hash::from_slice(update.payment_hash.as_slice())
				.expect("payment hash must be 32 bytes"))?;
		}
	}

	if max_index > start_index {
		let created = kind == ListsendpaysIndex::Created;
		db.store_lightning_payment_index(lightning_node_id, created, max_index).await?;

		trace!("Processing lightning payment done ({}) new start index {} for node {}",
			label, max_index, lightning_node_id,
		);
	}

	Ok(max_index)
}

async fn verify_and_update_invoice(
	db: &database::Db,
	updated_index: u64,
	payment_hash: sha256::Hash,
	payment_error: Option<String>,
	preimage: Option<Vec<u8>>,
	payment_amount_msat: Option<i64>,
	olipa: &LightningInvoicePaymentAttempt,
	status: LightningInvoicePaymentStatus,
) -> anyhow::Result<bool> {
	let li = db.get_lightning_invoice_by_payment_hash(payment_hash).await?;

	if li.preimage.is_some() ||
		li.payment_status == LightningInvoicePaymentStatus::Succeeded ||
		li.payment_status == LightningInvoicePaymentStatus::Failed {
		error!("Skipped update {} because lightning invoice payment already in final state.", updated_index);

		return Ok(false);
	}

	if li.lightning_invoice_id != olipa.lightning_invoice_id {
		error!("Skipped update {} because lightning invoice payment hash mismatch.", updated_index);

		return Ok(false);
	}

	if li.payment_status != olipa.status {
		error!("Lightning invoice payment {} not in the same state as the invoice itself {}.",
			olipa.status, li.payment_status,
		);
	}

	db.store_lightning_invoice_payment_attempt_status(
		olipa.lightning_invoice_payment_attempt_id,
		status,
		payment_error,
		olipa.updated_at,
	).await?;

	db.store_lightning_invoice_status(
		li.lightning_invoice_id,
		status,
		preimage,
		payment_amount_msat,
		li.updated_at,
	).await?;

	Ok(true)
}
