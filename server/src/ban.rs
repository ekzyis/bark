
use std::collections::HashMap;
use std::sync::Arc;
use chrono::{DateTime, Local};
use ark::VtxoId;
use crate::{database, telemetry};
use crate::database::vtxo_bans::{VtxoBan, VtxoBanStatus};

pub async fn load_from_db(db: &database::Db) -> anyhow::Result<HashMap<VtxoId, VtxoBan>> {
	let vtxo_bans = db.load_vtxo_bans().await?;

	let mut bans = HashMap::new();
	for v in vtxo_bans {
		bans.insert(*v.vtxo_id(), v);
	}

	telemetry::set_vtxo_bans_metrics(bans.len());

	Ok(bans)
}


#[derive(Debug)]
struct VtxoBansInner {
	vtxos: HashMap<VtxoId, VtxoBan>,
}

/// Simple locking structure to keep track of vtxos that are currently under review.
#[derive(Clone)]
pub struct VtxoBans {
	db: database::Db,
	inner: Arc<parking_lot::RwLock<VtxoBansInner>>,
}

#[derive(Debug, thiserror::Error)]
#[error("VTXO is already banned: {id}")]
pub struct VtxoAlreadyBannedError {
	pub id: VtxoId,
}

#[derive(Debug, thiserror::Error)]
#[error("VTXO is banned: {id}")]
pub struct VtxoIsBannedError {
	pub id: VtxoId,
}

#[derive(Debug, thiserror::Error)]
#[error("VTXO is not banned: {id}")]
pub struct VtxoIsNotBannedError {
	pub id: VtxoId,
}

impl VtxoBans {
	pub async fn new(db: &database::Db) -> anyhow::Result<VtxoBans> {
		Ok(VtxoBans {
			db: db.clone(),
			inner: Arc::new(parking_lot::RwLock::new(VtxoBansInner {
				vtxos: HashMap::from(load_from_db(db).await?)
			}))
		})
	}

	pub async fn reload(&self) -> anyhow::Result<()> {
		self.inner.write().vtxos = HashMap::from(load_from_db(&self.db).await?);
		self.vtxos().await;
		Ok(())
	}

	pub async fn ban(
		&self,
		vtxo_ids: impl IntoIterator<Item = VtxoId>,
		expires_at: DateTime<Local>,
	) -> Result<(), VtxoAlreadyBannedError> {
		let vtxo_ids: Vec<VtxoId> = vtxo_ids.into_iter().collect();

		// Check if any vtxo is already banned with a read lock
		{
			let inner = self.inner.read();
			for vtxo_id in &vtxo_ids {
				if inner.vtxos.contains_key(&vtxo_id) {
					return Err(VtxoAlreadyBannedError { id: *vtxo_id });
				}
			}
		}

		let mut stored_bans = Vec::with_capacity(vtxo_ids.len());
		for vtxo_id in vtxo_ids {
			let v = self.db.store_vtxo_ban(vtxo_id, expires_at).await
				.expect("store_vtxo_ban failed:");
			stored_bans.push(v);
		}

		let mut inner = self.inner.write();
		for ban in stored_bans {
			inner.vtxos.insert(ban.vtxo_id, ban);
		}

		telemetry::set_vtxo_bans_metrics(inner.vtxos.len());

		Ok(())
	}

	pub async fn unban(
		&self,
		vtxo_ids: impl IntoIterator<Item = VtxoId>,
	) -> Result<(), VtxoIsNotBannedError> {
		let vtxo_ids: Vec<VtxoId> = vtxo_ids.into_iter().collect();

		// Check if any vtxo is not banned with a read lock
		{
			let inner = self.inner.read();
			for vtxo_id in &vtxo_ids {
				if !inner.vtxos.contains_key(vtxo_id) {
					return Err(VtxoIsNotBannedError { id: *vtxo_id });
				}
			}
		}

		self.db.store_vtxo_ban_status(vtxo_ids.clone(), VtxoBanStatus::Removed).await
			.expect("store_vtxo_ban_status failed:");

		let mut inner = self.inner.write();
		for vtxo_id in vtxo_ids {
			inner.vtxos.remove(&vtxo_id);
		}

		telemetry::set_vtxo_bans_metrics(inner.vtxos.len());

		Ok(())
	}

	pub async fn vtxos(&self) -> HashMap<VtxoId, VtxoBan> {
		let now = Local::now();

		// First, check if there are any expired vtxos with a read lock
		let has_expired = {
			let inner = self.inner.read();
			inner.vtxos.values().any(|v| v.expires_at <= now)
		};

		// Only acquire write lock if we need to remove expired vtxos
		if has_expired {
			let expired_vtxos = {
				let mut inner = self.inner.write();
				let mut expired_vtxos = inner.vtxos.keys().cloned().collect::<Vec<_>>();
				inner.vtxos.retain(|_, v| v.expires_at > now);
				expired_vtxos.retain(|i| !inner.vtxos.contains_key(i));
				expired_vtxos
			};

			self.db.store_vtxo_ban_status(expired_vtxos, VtxoBanStatus::Expired).await
				.expect("store_vtxo_ban_status failed:");
		}

		let inner = self.inner.read();
		telemetry::set_vtxo_bans_metrics(inner.vtxos.len());
		inner.vtxos.clone()
	}

	pub async fn check_not_banned(
		&self,
		vtxo_ids: impl IntoIterator<Item = VtxoId>,
	) -> Result<(), VtxoIsBannedError> {
		let vtxo_bans = self.vtxos().await;
		for vtxo_id in vtxo_ids {
			if vtxo_bans.contains_key(&vtxo_id) {
				return Err(VtxoIsBannedError { id: vtxo_id });
			}
		}

		Ok(())
	}
}
