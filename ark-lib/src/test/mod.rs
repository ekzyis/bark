use crate::{vtxo::GenesisTransition, Vtxo};

use self::dummy::dummy_signature;

pub mod dummy;

impl Vtxo {
	pub fn invalidate_final_sig(&mut self) {
		let fake = dummy_signature();
		let item = self.genesis.last_mut().unwrap();
		match item.transition {
			GenesisTransition::Cosigned { ref mut signature, .. } => *signature = fake,
			GenesisTransition::Arkoor { ref mut signature, .. } => {
				signature.replace(fake).expect("didn't have arkoor signature");
			},
		}
	}
}
