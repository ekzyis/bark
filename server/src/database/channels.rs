use crate::database::Tx;

impl<'t> Tx<'t> {
	/// Persist (or replace) a channel-monitor blob. Full re-serialization
	/// on every update — the upsert replaces the row, so initial persist
	/// and update share one path. Un-archives on write: LDK re-persisting
	/// a monitor it knows means the monitor is live.
	pub async fn upsert_ldk_channel_monitor(
		&self,
		monitor_name: &str,
		monitor: &[u8],
	) -> anyhow::Result<()> {
		self.execute("
			INSERT INTO ldk_channel_monitor (monitor_name, monitor)
			VALUES ($1, $2)
			ON CONFLICT (monitor_name) DO UPDATE
			SET monitor = EXCLUDED.monitor, archived_at = NULL, updated_at = NOW()
		", &[&monitor_name, &monitor]).await?;
		Ok(())
	}

	/// Soft-delete a monitor LDK considers prunable. The blob is retained:
	/// monitors are justice state and archiving is LDK's opinion, not a
	/// proof nothing will ever need the bytes again.
	pub async fn archive_ldk_channel_monitor(&self, monitor_name: &str) -> anyhow::Result<()> {
		self.execute("
			UPDATE ldk_channel_monitor
			SET archived_at = NOW(), updated_at = NOW()
			WHERE monitor_name = $1
		", &[&monitor_name]).await?;
		Ok(())
	}

	/// Every live (un-archived) monitor blob, for node reload.
	pub async fn load_ldk_channel_monitors(&self) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
		let rows = self.query("
			SELECT monitor_name, monitor
			FROM ldk_channel_monitor
			WHERE archived_at IS NULL
		", &[]).await?;
		Ok(rows.into_iter().map(|row| (row.get(0), row.get(1))).collect())
	}

	/// Persist (or replace) the singleton serialized `ChannelManager`.
	pub async fn upsert_ldk_channel_manager(&self, manager: &[u8]) -> anyhow::Result<()> {
		self.execute("
			INSERT INTO ldk_channel_manager (id, manager)
			VALUES (0, $1)
			ON CONFLICT (id) DO UPDATE
			SET manager = EXCLUDED.manager, updated_at = NOW()
		", &[&manager]).await?;
		Ok(())
	}

	/// The singleton serialized `ChannelManager`, if one was ever persisted.
	pub async fn load_ldk_channel_manager(&self) -> anyhow::Result<Option<Vec<u8>>> {
		let row = self.query_opt("
			SELECT manager FROM ldk_channel_manager WHERE id = 0
		", &[]).await?;
		Ok(row.map(|row| row.get(0)))
	}
}
