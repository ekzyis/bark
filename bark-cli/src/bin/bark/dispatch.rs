//! Executes a parsed command against a running barkd, printing the same
//! JSON models the in-process CLI printed (they are the identical bark-json
//! types, rendered by the same formatter).

use std::cmp::Ordering;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{bail, Context};
use log::{info, warn};

use bark_json::primitives::VtxoStateInfo;
use bark_rest_client::apis::configuration::Configuration;
use bark_rest_client::apis::{
	boards_api, bitcoin_api, exits_api, history_api, lightning_api, onchain_api, wallet_api,
};
use bark_rest_client::models;

use bark_cli::util::output_json;

use crate::connect::RestResultExt;
use crate::cli::{
	AddressCommand, AddressLookupFilter, Command, ExitCommand, LightningCommand,
	LightningStatusFilterGroup, OnchainCommand, PayCommand, ReceiveCommand,
};

/// How often to poll a lightning payment or receive when `--wait` is given.
const WAIT_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// How often to re-attempt exit progress when `--wait` is given.
const EXIT_WAIT_INTERVAL: Duration = Duration::from_secs(60);

pub async fn execute_command(command: Command, config: &Configuration) -> anyhow::Result<()> {
	match command {
		Command::Create(_) | Command::Status | Command::Start
		| Command::Stop | Command::Logs { .. } =>
			unreachable!("handled before dispatch"),
		Command::ArkInfo => {
			match wallet_api::ark_info(config).await {
				Ok(info) => output_json(&info),
				Err(_) => warn!("Could not connect with Ark server."),
			}
		},
		Command::Address { index, subcommand } => {
			match subcommand {
				Some(AddressCommand::Lookup { filter: AddressLookupFilter { address, index } }) => {
					let address = if let Some(address) = address {
						address
					} else if let Some(index) = index {
						wallet_api::peek_address(config, index as i32).await.rest()?.address
					} else {
						unreachable!("clap requires --address or --index");
					};
					let movements = history_api::list(config, Some("ark"), Some(&address)).await.rest()?;
					output_json(&movements);
				},
				None => {
					let resp = if let Some(index) = index {
						wallet_api::peek_address(config, index as i32).await.rest()?
					} else {
						wallet_api::address(config).await.rest()?
					};
					println!("{}", resp.address);
				},
			}
		},
		Command::Balance => {
			let balance = wallet_api::balance(config).await.rest()?;
			output_json(&balance);
		},
		Command::Vtxos { all } => {
			let mut vtxos = wallet_api::vtxos(config, Some(all)).await.rest()?;

			vtxos.sort_by(|a, b| {
				match (&a.state, &b.state) {
					(VtxoStateInfo::Spent, s) if !matches!(s, VtxoStateInfo::Spent) =>
						Ordering::Less,
					(VtxoStateInfo::Spendable, s) if !matches!(s, VtxoStateInfo::Spendable) =>
						Ordering::Greater,
					_ => a.vtxo.expiry_height.cmp(&b.vtxo.expiry_height),
				}
			});

			output_json(&vtxos);
		},
		Command::RawVtxo { vtxo_id } => {
			let resp = wallet_api::get_vtxo_encoded(config, &vtxo_id).await.rest()?;
			println!("{}", resp.encoded.0);
		},
		Command::History => {
			let mut movements = history_api::list(config, None, None).await.rest()?;
			// Movements are ordered from newest to oldest, so we reverse them to ensure the last
			// item in the terminal is the newest.
			movements.reverse();
			output_json(&movements);
		},
		Command::Refresh { vtxos, threshold_blocks, threshold_hours, all, counterparty } => {
			let resp = match (threshold_blocks, threshold_hours, counterparty, all, vtxos) {
				(Some(b), None, false, false, None) => refresh_expiring(config, b).await?,
				(None, Some(h), false, false, None) => refresh_expiring(config, h * 6).await?,
				(None, None, true, false, None) => {
					Some(wallet_api::refresh_counterparty(config).await.rest()?)
				},
				(None, None, false, true, None) => {
					Some(wallet_api::refresh_all(config).await.rest()?)
				},
				(None, None, false, false, Some(vtxos)) => {
					info!("Refreshing {} vtxos...", vtxos.len());
					let req = models::RefreshRequest { vtxos };
					Some(wallet_api::refresh_vtxos(config, req).await.rest()?)
				},
				_ => bail!("provide exactly one of --vtxo, --threshold-blocks, \
					--threshold-hours, --counterparty or --all"),
			};
			match resp {
				Some(resp) => output_json(&resp),
				None => info!("No round happened"),
			}
		},
		Command::Board { amount, all } => {
			let board = match (amount, all) {
				(Some(a), false) => {
					info!("Boarding {}...", a);
					let req = models::BoardRequest { amount_sat: a.to_sat() };
					boards_api::board_amount(config, req).await.rest()?
				},
				(None, true) => {
					info!("Boarding total balance...");
					boards_api::board_all(config).await.rest()?
				},
				_ => bail!("please provide either an amount or --all"),
			};
			output_json(&board);
		},
		Command::Send { destination, amount, comment, wait } => {
			let req = models::SendRequest {
				destination,
				amount_sat: amount.map(|a| a.to_sat()),
				comment,
			};
			let resp = wallet_api::send(config, req).await.rest()?;
			match resp.payment_hash {
				Some(hash) => {
					info!("Payment initiated: hash = {}", hash);
					if wait {
						wait_for_lightning_send(config, &hash.to_string()).await?;
					}
				},
				None => info!("Payment sent successfully!"),
			}
		},
		Command::SendOnchain { destination, amount } => {
			info!("Sending on-chain payment of {} to {}", amount, destination);
			let req = models::SendOnchainRequest {
				destination,
				amount_sat: amount.to_sat(),
			};
			let resp = wallet_api::send_onchain(config, req).await.rest()?;
			output_json(&resp);
		},
		Command::Offboard { address, vtxos, all } => {
			let resp = match (vtxos, all) {
				(Some(vtxos), false) => {
					info!("Offboarding {} vtxos...", vtxos.len());
					let req = models::OffboardVtxosRequest { address, vtxos };
					wallet_api::offboard_vtxos(config, req).await.rest()?
				},
				(None, true) => {
					info!("Offboarding all off-chain funds...");
					let req = models::OffboardAllRequest { address };
					wallet_api::offboard_all(config, req).await.rest()?
				},
				_ => bail!("Either --vtxos or --all argument must be provided to offboard"),
			};
			output_json(&resp);
		},
		Command::Onchain(cmd) => execute_onchain_command(cmd, config).await?,
		Command::Exit(cmd) => execute_exit_command(cmd, config).await?,
		Command::Lightning(cmd) => execute_lightning_command(cmd, config).await?,
	}
	Ok(())
}

/// Client-side equivalent of the wallet's `get_expiring_vtxos`: select the
/// spendable VTXOs expiring within `threshold` blocks of the current tip
/// and refresh those. Returns `None` if there is nothing to refresh.
async fn refresh_expiring(
	config: &Configuration,
	threshold: u32,
) -> anyhow::Result<Option<models::PendingRoundInfo>> {
	let tip = bitcoin_api::tip(config).await.rest()?.tip_height;
	let vtxos = wallet_api::vtxos(config, Some(false)).await.rest()?
		.into_iter()
		.filter(|v| {
			matches!(v.state, VtxoStateInfo::Spendable)
				&& v.vtxo.expiry_height.saturating_sub(tip) <= threshold
		})
		.map(|v| v.vtxo.id.to_string())
		.collect::<Vec<_>>();

	if vtxos.is_empty() {
		return Ok(None);
	}
	info!("Refreshing {} vtxos...", vtxos.len());
	let req = models::RefreshRequest { vtxos };
	Ok(Some(wallet_api::refresh_vtxos(config, req).await.rest()?))
}

/// Poll the send status until the payment settles or the wallet loses
/// track of it; the daemon drives the payment forward in the background.
async fn wait_for_lightning_send(config: &Configuration, hash: &str) -> anyhow::Result<()> {
	loop {
		let status = lightning_api::get_send_status(config, hash).await.rest()?;
		match status.state.as_str() {
			"paid" => {
				info!("Payment completed: hash = {}", status.payment_hash);
				return Ok(());
			},
			// The wallet has no trace anymore: the payment failed and its
			// HTLCs were revoked.
			"unknown" => bail!("payment failed: hash = {}", hash),
			_ => tokio::time::sleep(WAIT_POLL_INTERVAL).await,
		}
	}
}

async fn execute_onchain_command(
	cmd: OnchainCommand,
	config: &Configuration,
) -> anyhow::Result<()> {
	match cmd {
		OnchainCommand::Balance => {
			let balance = onchain_api::onchain_balance(config).await.rest()?;
			output_json(&balance);
		},
		OnchainCommand::Address => {
			let address = onchain_api::onchain_address(config).await.rest()?;
			output_json(&address);
		},
		OnchainCommand::Send { destination, amount } => {
			let req = models::OnchainSendRequest {
				destination,
				amount_sat: amount.to_sat(),
			};
			let resp = onchain_api::onchain_send(config, req).await.rest()?;
			output_json(&resp);
		},
		OnchainCommand::SendMany { destinations, immediate } => {
			let req = models::OnchainSendManyRequest {
				destinations,
				immediate: Some(immediate),
			};
			let resp = onchain_api::onchain_send_many(config, req).await.rest()?;
			output_json(&resp);
		},
		OnchainCommand::Drain { destination } => {
			let req = models::OnchainDrainRequest { destination };
			let resp = onchain_api::onchain_drain(config, req).await.rest()?;
			output_json(&resp);
		},
		OnchainCommand::Utxos => {
			let utxos = onchain_api::onchain_utxos(config).await.rest()?;
			output_json(&utxos);
		},
		OnchainCommand::Transactions => {
			let transactions = onchain_api::onchain_transactions(config).await.rest()?;
			output_json(&transactions);
		},
	}
	Ok(())
}

async fn execute_exit_command(cmd: ExitCommand, config: &Configuration) -> anyhow::Result<()> {
	match cmd {
		ExitCommand::Status { vtxo, history, transactions } => {
			let status = exits_api::get_exit_status_by_vtxo_id(
				config, &vtxo, Some(history), Some(transactions),
			).await.rest()?;
			output_json(&status);
		},
		ExitCommand::List { history, transactions } => {
			let statuses = exits_api::get_all_exit_status(
				config, Some(history), Some(transactions),
			).await.rest()?;
			output_json(&statuses);
		},
		ExitCommand::Start { vtxos, all } => {
			if !all && vtxos.is_empty() {
				bail!("No exit to start. Use either the --vtxo or --all flag.")
			}
			let resp = if all {
				exits_api::exit_start_all(config).await.rest()?
			} else {
				let req = models::ExitStartRequest { vtxos };
				exits_api::exit_start_vtxos(config, req).await.rest()?
			};
			info!("{}", resp.message);
		},
		ExitCommand::Progress { wait, fee_rate } => {
			let progress = || async {
				let req = models::ExitProgressRequest { wait: None, fee_rate };
				exits_api::exit_progress(config, req).await
			};
			let resp = if wait {
				loop {
					let resp = progress().await.rest()?;
					if resp.done {
						break resp;
					}
					info!("Sleeping for a minute, then will continue...");
					tokio::time::sleep(EXIT_WAIT_INTERVAL).await;
				}
			} else {
				progress().await.rest()?
			};
			output_json(&resp);
		},
		ExitCommand::Claim { destination, vtxos, all } => {
			let resp = match (vtxos, all) {
				(Some(vtxos), false) => {
					let req = models::ExitClaimVtxosRequest {
						destination,
						vtxos,
						fee_rate: None,
					};
					exits_api::exit_claim_vtxos(config, req).await.rest()?
				},
				(None, true) => {
					let req = models::ExitClaimAllRequest {
						destination,
						fee_rate: None,
					};
					exits_api::exit_claim_all(config, req).await.rest()?
				},
				(None, false) => bail!("Either --vtxo or --all must be specified"),
				(Some(_), true) => bail!("Cannot specify both --vtxo and --all"),
			};
			info!("{}", resp.message);
		},
	}
	Ok(())
}

/// Returns the identifier and whether it is a preimage. A preimage and a
/// payment hash are both 32-byte hex, so the endpoints can't infer it.
fn identifier_from_filter(
	filter_args: LightningStatusFilterGroup,
) -> anyhow::Result<(String, bool)> {
	match (filter_args.filter, filter_args.preimage) {
		(Some(filter), None) => Ok((filter, false)),
		(None, Some(preimage)) => Ok((preimage, true)),
		(None, None) => bail!("need to provide a filter"),
		(Some(_), Some(_)) => bail!("cannot provide both filter and preimage"),
	}
}

async fn execute_lightning_command(
	cmd: LightningCommand,
	config: &Configuration,
) -> anyhow::Result<()> {
	match cmd {
		LightningCommand::Pay(pay_cmd) => match pay_cmd {
			PayCommand::Invoice { invoice, amount, comment, wait } => {
				let req = models::LightningPayRequest {
					destination: invoice,
					amount_sat: amount.map(|a| a.to_sat()),
					comment,
				};
				let resp = lightning_api::pay(config, req).await.rest()?;
				let hash = resp.payment_hash
					.context("barkd did not report a payment hash")?;
				info!("Payment initiated: hash = {}", hash);
				if wait {
					wait_for_lightning_send(config, &hash.to_string()).await?;
				}
			},
			PayCommand::Status { filter_args } => {
				let (identifier, preimage) = identifier_from_filter(filter_args)?;
				// The endpoint takes a payment hash or invoice; a preimage is
				// resolved to its payment hash client-side.
				let identifier = if preimage {
					let preimage = ark::lightning::Preimage::from_str(&identifier)
						.context("invalid preimage")?;
					ark::lightning::PaymentHash::from(preimage).to_string()
				} else {
					identifier
				};
				let status = lightning_api::get_send_status(config, &identifier)
					.await.rest()?;
				output_json(&status);
			},
		},
		LightningCommand::Receive(receive_cmd) => match receive_cmd {
			ReceiveCommand::Status { filter_args } => {
				let (identifier, _) = identifier_from_filter(filter_args)?;
				let status = lightning_api::get_receive_status(config, &identifier).await.rest()?;
				output_json(&status);
			},
			ReceiveCommand::Cancel { payment } => {
				lightning_api::cancel_receive(config, &payment).await.rest()?;
				info!("Lightning receive canceled successfully");
			},
		},
		LightningCommand::Invoice { amount, description, wait, token } => {
			let req = models::LightningInvoiceRequest {
				amount_sat: amount.to_sat(),
				description,
				token,
			};
			let resp = lightning_api::generate_invoice(config, req).await.rest()?;
			let invoice = resp.invoice.clone();
			output_json(&resp);
			if wait {
				loop {
					let status = lightning_api::get_receive_status(config, &invoice).await.rest()?;
					if status.state == "settled" {
						info!("Payment received: hash = {}", status.payment_hash);
						break;
					}
					tokio::time::sleep(WAIT_POLL_INTERVAL).await;
				}
			}
		},
		LightningCommand::Invoices => {
			let receives = lightning_api::list_receive_statuses(config).await.rest()?;
			output_json(&receives);
		},
	}
	Ok(())
}
