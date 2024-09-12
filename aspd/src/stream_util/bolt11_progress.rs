use std::future::Future;
use std::pin::Pin;
use std::task::Poll;

use bitcoin::hashes::Hash;
use lightning_invoice::Bolt11Invoice;
use tokio_stream::Stream;
use tokio_stream::wrappers::{BroadcastStream, errors::BroadcastStreamRecvError};
use tokio::task::JoinHandle;

use tokio::sync::broadcast;
use bark_cln::subscribe_sendpay::SendpaySubscriptionItem;

use crate::rpc;

pub struct Bolt11ProgressStream {
	progress_reports: Pin<Box<dyn Stream<Item = Result<SendpaySubscriptionItem, BroadcastStreamRecvError> > + Send>>,
	payment_future: Pin<Box<JoinHandle<anyhow::Result<Vec<u8>>>>>,
	payment_hash: Vec<u8>,
	invoice: Bolt11Invoice,
	done: bool
}

impl Bolt11ProgressStream {
	pub fn new(
		progress_stream: broadcast::Receiver<SendpaySubscriptionItem>,
		payment_future: JoinHandle<anyhow::Result<Vec<u8>>>,
		bolt11: Bolt11Invoice
	) -> Self {
		let stream = BroadcastStream::new(progress_stream);

			Self {
				payment_hash: bolt11.payment_hash().as_byte_array().to_vec(),
				invoice: bolt11,
				done: false,
				payment_future: Box::pin(payment_future),
				progress_reports: Box::pin(stream)
			}
		}
}

impl tokio_stream::Stream for Bolt11ProgressStream {

	type Item = Result<rpc::Bolt11PaymentUpdate, tonic::Status>;

	fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Option<Self::Item>> {
		if self.done { return Poll::Ready(None); }

		// Check first if the payment is completed
		// In that case we return the last report and close the Stream
		match self.payment_future.as_mut().poll(cx) {
			Poll::Ready(data) => {
				self.done = true;
				return Poll::Ready(Some(Ok(self.read_final_result(data))));
			},
			Poll::Pending => {}
		};

		// Otherwise, try to give an update to the user
		match self.progress_reports.as_mut().poll_next(cx) {
			Poll::Ready(Some(Ok(t))) => Poll::Ready(Some(Ok(to_progress(t, self.payment_hash.clone())))),
			// The error behavior doesn't really matter here
			// It doesn't matter that much if we miss a progress report
			Poll::Ready(_) => Poll::Pending,
			Poll::Pending => Poll::Pending
		}
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		return (0, None)
	}
}
impl Bolt11ProgressStream {
	fn read_final_result(&self, data : Result<anyhow::Result<Vec<u8>>, tokio::task::JoinError>) -> rpc::Bolt11PaymentUpdate {
		let data = data.expect("The JoinHandle used to check if a payment is complete failed.");
		match data {
			Ok(preimage) => {
				rpc::Bolt11PaymentUpdate {
					progress_message: format!("Payment completed: {}", self.invoice.to_string()),
					payment_hash: self.payment_hash.clone(),
					status: rpc::PaymentStatus::Complete as i32,
					payment_preimage: Some(preimage)
				}
			},
			Err(_) => {
				rpc::Bolt11PaymentUpdate {
					progress_message: format!("Payment failed {}", self.invoice.to_string()),
					payment_hash: self.payment_hash.clone(),
					status: rpc::PaymentStatus::Failed as i32,
					payment_preimage: None
				}
			}
		}
	}
}

fn to_progress(item: SendpaySubscriptionItem, hash: Vec<u8>) -> rpc::Bolt11PaymentUpdate {

	rpc::Bolt11PaymentUpdate {
		status: rpc::PaymentStatus::from(item.status.clone()) as i32,
		progress_message: format!("{} payment-part for hash {:?} - Attempt {} part {} to status {}", item.kind, item.payment_hash, item.group_id, item.part_id, item.status),
		payment_hash: hash,
		payment_preimage: item.payment_preimage.clone()
	}

}
