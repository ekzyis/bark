use std::{path::Path, sync::Arc};

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Mutex;

pub trait LogHandler {
	/// Process a log line. Return true when you're done.
	fn process_log(&mut self, line: &str) -> bool;
}

impl<F> LogHandler for F
where
	F: FnMut(&str) -> bool,
{
	fn process_log(&mut self, line: &str) -> bool {
		self(line)
	}
}

pub struct LogProcessor {
	handlers: Arc<Mutex<Vec<Box<dyn LogHandler + Send + Sync + 'static>>>>,
}

impl LogProcessor {
	pub fn new() -> Self {
		Self {
			handlers: Arc::new(Mutex::new(vec![])),
		}
	}

	pub async fn process_log_file<P: AsRef<Path>>(&self, filename: P) -> ! {
		let file = tokio::fs::File::open(&filename).await.expect("failed to open log file");
		let buf_reader = BufReader::new(file);
		let mut lines = buf_reader.lines();

		loop {
			match lines.next_line().await.expect("I/O error on log file handle") {
				Some(line) => {
					for handler in self.handlers.lock().await.iter_mut() {
						handler.process_log(&line);
					}
				},
				None => {
					tokio::time::sleep(std::time::Duration::from_millis(50)).await;
				},
			}
		}
	}

	pub async fn add_handler<L: LogHandler + Send + Sync + 'static>(&self, log_handler: L) {
		let mut handlers = self.handlers.lock().await;
		handlers.push(Box::new(log_handler));
	}
}