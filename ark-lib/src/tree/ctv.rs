
use std::io;

use bitcoin::{
	opcodes, taproot, Amount, OutPoint, Script, ScriptBuf, Sequence, Transaction, TxIn, TxOut,
	Weight, Witness,
};
use bitcoin::hashes::Hash;
use bitcoin::secp256k1::PublicKey;
use bitcoin_ext::{fee, TemplateHash, TransactionExt, NUMS_H_XONLY, P2WSH_DUST};

use crate::rounds::ROUND_TX_VTXO_VOUT;
use crate::{util, BlockHeight, RoundVtxo, Vtxo, VtxoRequest, VtxoSpec};
use crate::tree::{self, Tree};


/// The witness weight to spend a node transaction.
pub const NODE_SPEND_WEIGHT: Weight = Weight::from_wu(0);

const OP_CTV: opcodes::Opcode = opcodes::all::OP_NOP4;


/// Construct OP_CTV script.
fn ctv_script(template_hash: &TemplateHash) -> ScriptBuf {
	Script::builder()
		.push_slice(&template_hash.to_byte_array())
		.push_opcode(OP_CTV)
		.into_script()
}

/// All the information that uniquely specifies a VTXO tree before it has been signed.
#[derive(Debug, Clone, Eq, PartialEq, Deserialize, Serialize)]
pub struct VtxoTreeSpec {
	pub vtxos: Vec<VtxoRequest>,
	pub asp_pk: PublicKey,
	pub expiry_height: u32,
	pub exit_delta: u16,
}

impl VtxoTreeSpec {
	pub fn new(
		vtxos: Vec<VtxoRequest>,
		asp_pk: PublicKey,
		expiry_height: BlockHeight,
		exit_delta: u16,
	) -> VtxoTreeSpec {
		assert_ne!(vtxos.len(), 0);
		VtxoTreeSpec { vtxos, asp_pk, expiry_height: expiry_height as u32, exit_delta }
	}

	pub fn encode(&self) -> Vec<u8> {
		let mut buf = Vec::new();
		ciborium::into_writer(self, &mut buf).unwrap();
		buf
	}

	pub fn decode(bytes: &[u8]) -> Result<Self, ciborium::de::Error<io::Error>> {
		Ok(ciborium::from_reader(bytes)?)
	}

	pub fn nb_leaves(&self) -> usize {
		self.vtxos.len()
	}

	pub fn nb_nodes(&self) -> usize {
		Tree::nb_nodes_for_leaves(self.nb_leaves())
	}

	pub fn iter_vtxos(&self) -> impl Iterator<Item = &VtxoRequest> {
		self.vtxos.iter()
	}

	/// Get the leaf index of the given vtxo request.
	pub fn leaf_idx_of(&self, vtxo_request: &VtxoRequest) -> Option<usize> {
		self.vtxos.iter().position(|e| e == vtxo_request)
	}

	/// Calculate the total value needed in the tree.
	///
	/// This accounts for
	/// - all vtxos getting their value
	/// - a dust fee anchor at each node, both internal and leaves
	pub fn total_required_value(&self) -> Amount {
		self.vtxos.iter().map(|d| d.amount).sum::<Amount>()
			+ P2WSH_DUST * Tree::nb_nodes_for_leaves(self.nb_leaves()) as u64
	}

	/// The expiry clause hidden in the node taproot as only script.
	fn expiry_clause(&self) -> ScriptBuf {
		let pk = self.asp_pk.x_only_public_key().0;
		util::timelock_sign(self.expiry_height, pk)
	}

	fn node_taproot(&self, template: &TemplateHash) -> taproot::TaprootSpendInfo {
		taproot::TaprootBuilder::new()
			.add_leaf(1, ctv_script(template)).unwrap()
			.add_leaf(1, self.expiry_clause()).unwrap()
			.finalize(&util::SECP, *NUMS_H_XONLY).unwrap()
	}

	fn node_ctv_witness(&self, template: &TemplateHash) -> Witness {
		let script = ctv_script(template);
		let taproot = taproot::TaprootBuilder::new()
			.add_leaf(1, ctv_script(template)).unwrap()
			.add_leaf(1, self.expiry_clause()).unwrap()
			.finalize(&util::SECP, *NUMS_H_XONLY).unwrap();

		Witness::from_slice(&[
			// first the tapscript
			script.to_bytes(),
			// then the control block
			taproot.control_block(
				&(script.clone(), taproot::LeafVersion::TapScript),
			).unwrap().serialize(),
		])
	}

	fn node_spk(&self, template: &TemplateHash) -> ScriptBuf {
		ScriptBuf::new_p2tr_tweaked(self.node_taproot(template).output_key())
	}

	/// The scriptPubkey used on the vtxo output of the round tx.
	pub fn round_tx_taproot(&self) -> taproot::TaprootSpendInfo {
		let template = self.transactions(None).last().unwrap()
			.template_hash(ROUND_TX_VTXO_VOUT as usize);
		self.node_taproot(&template)
	}

	/// The scriptPubkey used on the vtxo output of the round tx.
	pub fn round_tx_spk(&self) -> ScriptBuf {
		ScriptBuf::new_p2tr_tweaked(self.round_tx_taproot().output_key())
	}

	/// The vtxo output of the round tx.
	pub fn round_tx_txout(&self) -> TxOut {
		TxOut {
			script_pubkey: self.round_tx_spk(),
			value: self.total_required_value(),
		}
	}

	fn node_tx<'a>(&self, children: impl Iterator<Item=&'a Transaction>) -> Transaction {
		let mut ret = Transaction {
			version: bitcoin::transaction::Version(3),
			lock_time: bitcoin::absolute::LockTime::ZERO,
			input: vec![TxIn {
				previous_output: OutPoint::null(), // we will fill this later
				sequence: Sequence::MAX,
				script_sig: ScriptBuf::new(),
				witness: Witness::new(),
			}],
			output: children.map(|tx| {
				TxOut {
					script_pubkey: self.node_spk(&tx.template_hash(0)),
					value: tx.output_value(),
				}
			}).chain(Some(fee::dust_anchor())).collect(),
		};
		let template = ret.template_hash(0);
		ret.input[0].witness = self.node_ctv_witness(&template);
		ret
	}

	fn leaf_tx(&self, vtxo: &VtxoRequest) -> Transaction {
		let mut ret = crate::vtxo::create_exit_tx(
			vtxo.pubkey,
			self.asp_pk,
			self.exit_delta,
			vtxo.amount,
			OutPoint::null(),
			None,
		);
		let template = ret.template_hash(0);
		ret.input[0].witness = self.node_ctv_witness(&template);
		ret
	}

	/// Return unsigned transactions for all nodes from leaves to root.
	pub fn transactions(&self, utxo: Option<OutPoint>) -> Vec<Transaction> {
		let tree = Tree::new(self.nb_leaves());

		let mut txs = Vec::with_capacity(tree.nb_nodes());
		for node in tree.iter() {
			let tx = if node.is_leaf() {
				self.leaf_tx(&self.vtxos[node.idx()]).clone()
			} else {
				let mut buf = [None; tree::RADIX];
				for (idx, child) in node.children().enumerate() {
					buf[idx] = Some(&txs[child]);
				}
				self.node_tx(buf.iter().filter_map(|x| *x))
			};
			txs.push(tx.clone());
		};

		// set the prevouts
		if let Some(utxo) = utxo {
			txs.last_mut().unwrap().input[0].previous_output = utxo;
			for node in tree.iter().rev() {
				let txid = txs[node.idx()].compute_txid();
				for (i, child) in node.children().enumerate() {
					let point = OutPoint::new(txid, i as u32);
					txs[child].input[0].previous_output = point;
				}
			}
		}

		txs
	}

	pub fn to_final_spec(self, point: OutPoint) -> FinalVtxoTreeSpec {
		FinalVtxoTreeSpec {
			spec: self,
			point,
		}
	}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinalVtxoTreeSpec {
	pub spec: VtxoTreeSpec,
	pub point: OutPoint,
}

impl FinalVtxoTreeSpec {
	pub fn encode(&self) -> Vec<u8> {
		let mut buf = Vec::new();
		ciborium::into_writer(self, &mut buf).unwrap();
		buf
	}

	pub fn decode(bytes: &[u8]) -> Result<Self, ciborium::de::Error<io::Error>> {
		Ok(ciborium::from_reader(bytes)?)
	}

	pub fn into_cached_tree(self) -> CachedVtxoTree {
		CachedVtxoTree {
			txs: self.spec.transactions(Some(self.point)),
			spec: self,
		}
	}

	pub fn all_final_txs(&self) -> Vec<Transaction> {
		self.spec.transactions(Some(self.point))
	}
}

#[derive(Debug, Clone)]
pub struct CachedVtxoTree {
	pub spec: FinalVtxoTreeSpec,
	pub txs: Vec<Transaction>,
}

impl CachedVtxoTree {
	/// Construct the exit branch starting from the root ending in the leaf.
	pub fn exit_branch(&self, leaf_idx: usize) -> Option<Vec<&Transaction>> {
		if leaf_idx >= self.spec.spec.nb_leaves() {
			return None;
		}

		let tree = Tree::new(self.spec.spec.nb_leaves());
		let mut ret = tree.iter_branch(leaf_idx)
			.map(|n| &self.txs[n.idx()])
			.collect::<Vec<_>>();
		ret.reverse();
		Some(ret)
	}

	pub fn nb_leaves(&self) -> usize {
		self.spec.spec.nb_leaves()
	}

	/// Get all signed txs in this tree, starting with the leaves, towards the root.
	pub fn all_final_txs(&self) -> &[Transaction] {
		&self.txs
	}

	/// Construct all individual vtxos from this round.
	///
	/// This call is pretty wasteful.
	pub fn all_vtxos(&self) -> impl Iterator<Item = Vtxo> + '_ {
		self.spec.spec.vtxos.iter().enumerate().map(|(idx, req)| {
			Vtxo::Round(RoundVtxo {
				spec: VtxoSpec {
					user_pubkey: req.pubkey,
					asp_pubkey: self.spec.spec. asp_pk,
					expiry_height: self.spec.spec.expiry_height,
					exit_delta: self.spec.spec.exit_delta,
					amount: req.amount,
				},
				leaf_idx: idx,
				exit_branch: self.exit_branch(idx).unwrap().into_iter().cloned().collect(),
			})
		})
	}
}
