
use std::io;

use bitcoin::hashes::{sha256, Hash};
use bitcoin::{
	opcodes, taproot, Amount, OutPoint, Script, ScriptBuf, Sequence, Transaction, TxIn, TxOut,
	Txid, Witness,
};
use bitcoin::secp256k1::PublicKey;

use bitcoin_ext::{
	fee, BlockDelta, BlockHeight, TaprootSpendInfoExt, TemplateHash, TransactionExt, TxOutExt,
	NUMS_H_XONLY, OP_TEMPLATEHASH,
};

use crate::{ServerVtxoPolicy, Vtxo, VtxoId, VtxoPolicy, VtxoRequest, SECP};
use crate::encode::{
	LengthPrefixedVector, ProtocolDecodingError, ProtocolEncoding, ReadExt, WriteExt,
};
use crate::tree::{self, Tree};
use crate::tree::signed::{expiry_clause, leaf_cosign_taproot, UnlockHash};
use crate::vtxo::{self, Full, GenesisItem, GenesisTransition, MaybePreimage, ServerVtxo};
use crate::vtxo::policy::{check_block_delta, check_block_height};


/// Construct the covenant script that enforces that the spending tx's
/// template hash for the current input is equal to the given hash.
pub fn covenant_script(template_hash: TemplateHash) -> ScriptBuf {
	Script::builder()
		.push_slice(&template_hash.to_byte_array())
		.push_opcode(OP_TEMPLATEHASH)
		.push_opcode(opcodes::all::OP_EQUAL)
		.into_script()
}

/// The taproot of a covenant tree node output.
///
/// It has an unspendable (NUMS) internal key and two script paths:
/// the covenant clause and the expiry clause.
pub fn covenant_taproot(
	template_hash: TemplateHash,
	server_pubkey: PublicKey,
	expiry_height: BlockHeight,
) -> taproot::TaprootSpendInfo {
	taproot::TaprootBuilder::new()
		.add_leaf(1, covenant_script(template_hash)).unwrap()
		.add_leaf(1, expiry_clause(server_pubkey, expiry_height)).unwrap()
		.finalize(&SECP, *NUMS_H_XONLY).unwrap()
}

/// Construct the witness to spend a covenant tree node output through the
/// covenant script path.
///
/// Since our covenant script consumes no stack items, the witness only
/// contains the script and the control block.
pub fn covenant_spend_witness(
	template_hash: TemplateHash,
	server_pubkey: PublicKey,
	expiry_height: BlockHeight,
) -> Witness {
	let script = covenant_script(template_hash);
	let taproot = covenant_taproot(template_hash, server_pubkey, expiry_height);
	let control_block = taproot
		.control_block(&(script.clone(), taproot::LeafVersion::TapScript))
		.expect("covenant script is in the taproot")
		.serialize();
	Witness::from_slice(&[script.as_bytes(), &control_block[..]])
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VtxoLeafSpec {
	/// The actual VTXO request.
	pub vtxo: VtxoRequest,

	/// The unlock hash used to lock the VTXO before forfeits are signed
	pub unlock_hash: UnlockHash,
}

impl ProtocolEncoding for VtxoLeafSpec {
	fn encode<W: io::Write + ?Sized>(&self, w: &mut W) -> Result<(), io::Error> {
		self.vtxo.policy.encode(w)?;
		w.emit_u64(self.vtxo.amount.to_sat())?;
		self.unlock_hash.encode(w)?;
		Ok(())
	}

	fn decode<R: io::Read + ?Sized>(r: &mut R) -> Result<Self, ProtocolDecodingError> {
		Ok(VtxoLeafSpec {
			vtxo: VtxoRequest {
				policy: VtxoPolicy::decode(r)?,
				amount: Amount::from_sat(r.read_u64()?),
			},
			unlock_hash: sha256::Hash::decode(r)?,
		})
	}
}

/// All the information that uniquely specifies a covenant VTXO tree.
///
/// Unlike the signed VTXO tree, a covenant tree needs no signatures:
/// setting the funding utxo finalizes the tree.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct VtxoTreeSpec {
	pub vtxos: Vec<VtxoLeafSpec>,
	pub expiry_height: BlockHeight,
	pub server_pubkey: PublicKey,
	pub exit_delta: BlockDelta,

	/// Once this is set, the tree is final
	pub utxo: Option<OutPoint>,
}

#[derive(Clone, Copy)]
enum ChildSpec<'a> {
	Leaf {
		spec: &'a VtxoLeafSpec,
	},
	Internal {
		output_value: Amount,
		template_hash: TemplateHash,
	},
}

impl VtxoTreeSpec {
	pub fn new(
		vtxos: Vec<VtxoLeafSpec>,
		server_pubkey: PublicKey,
		expiry_height: BlockHeight,
		exit_delta: BlockDelta,
		utxo: Option<OutPoint>,
	) -> VtxoTreeSpec {
		assert_ne!(vtxos.len(), 0);
		VtxoTreeSpec { vtxos, server_pubkey, expiry_height, exit_delta, utxo }
	}

	/// Set the utxo that funds this tree, finalizing the tree.
	pub fn set_utxo(&mut self, utxo: OutPoint) {
		self.utxo = Some(utxo);
	}

	pub fn nb_leaves(&self) -> usize {
		self.vtxos.len()
	}

	pub fn nb_nodes(&self) -> usize {
		Tree::nb_nodes_for_leaves(self.nb_leaves())
	}

	pub fn nb_internal_nodes(&self) -> usize {
		Tree::nb_nodes_for_leaves(self.nb_leaves()).checked_sub(self.nb_leaves())
			.expect("tree can't have less nodes than leaves")
	}

	pub fn iter_vtxos(&self) -> impl Iterator<Item = &VtxoLeafSpec> {
		self.vtxos.iter()
	}

	/// Get the leaf index of the given leaf spec.
	pub fn leaf_idx_of(&self, leaf_spec: &VtxoLeafSpec) -> Option<usize> {
		self.vtxos.iter().position(|e| e == leaf_spec)
	}

	/// Get the leaf index of the given vtxo request.
	///
	/// Note that in the case of duplicate vtxo requests, this function can
	/// return any of the indices of these requests.
	pub fn leaf_idx_of_req(&self, vtxo_request: &VtxoRequest) -> Option<usize> {
		self.vtxos.iter().position(|e| e.vtxo == *vtxo_request)
	}

	/// Calculate the total value needed in the tree.
	///
	/// This accounts for
	/// - all vtxos getting their value
	pub fn total_required_value(&self) -> Amount {
		self.vtxos.iter().map(|d| d.vtxo.amount).sum::<Amount>()
	}

	/// Calculate the taproot spend info for a leaf node
	pub fn leaf_taproot(
		&self,
		user_pubkey: PublicKey,
		unlock_hash: UnlockHash,
	) -> taproot::TaprootSpendInfo {
		leaf_cosign_taproot(user_pubkey, self.server_pubkey, self.expiry_height, unlock_hash)
	}

	fn internal_taproot(&self, template_hash: TemplateHash) -> taproot::TaprootSpendInfo {
		covenant_taproot(template_hash, self.server_pubkey, self.expiry_height)
	}

	fn internal_spk(&self, template_hash: TemplateHash) -> ScriptBuf {
		ScriptBuf::new_p2tr_tweaked(self.internal_taproot(template_hash).output_key())
	}

	/// The scriptPubkey of the output that funds this tree.
	///
	/// Note that this constructs all the tree transactions.
	pub fn funding_tx_script_pubkey(&self) -> ScriptBuf {
		if self.nb_leaves() == 1 {
			// a single-leaf tree consists of just the leaf tx,
			// which spends the funding output directly
			let leaf = &self.vtxos[0];
			self.leaf_taproot(leaf.vtxo.policy.user_pubkey(), leaf.unlock_hash).script_pubkey()
		} else {
			let root_tx = self.transactions().pop().expect("tree has at least one node");
			self.internal_spk(root_tx.template_hash(0))
		}
	}

	/// The output that funds this tree.
	pub fn funding_tx_txout(&self) -> TxOut {
		TxOut {
			value: self.total_required_value(),
			script_pubkey: self.funding_tx_script_pubkey(),
		}
	}

	/// Create a node tx
	///
	/// The children are an iterator over the child specs, either leaves
	/// or internal nodes.
	fn node_tx<'a>(
		&self,
		children: impl Iterator<Item = ChildSpec<'a>>,
	) -> Transaction {
		let mut ret = Transaction {
			version: bitcoin::transaction::Version(3),
			lock_time: bitcoin::absolute::LockTime::ZERO,
			input: vec![TxIn {
				previous_output: OutPoint::null(), // we will fill this later
				sequence: Sequence::ZERO,
				script_sig: ScriptBuf::new(),
				witness: Witness::new(),
			}],
			output: children.map(|child| match child {
				ChildSpec::Leaf { spec } => {
					let taproot = self.leaf_taproot(
						spec.vtxo.policy.user_pubkey(),
						spec.unlock_hash,
					);
					TxOut {
						script_pubkey: taproot.script_pubkey(),
						value: spec.vtxo.amount,
					}
				},
				ChildSpec::Internal { output_value, template_hash } => {
					TxOut {
						script_pubkey: self.internal_spk(template_hash),
						value: output_value,
					}
				},
			}).chain(Some(fee::fee_anchor())).collect(),
		};
		// the node tx spends its parent's covenant output,
		// so it carries its own covenant witness
		let th = ret.template_hash(0);
		ret.input[0].witness = covenant_spend_witness(th, self.server_pubkey, self.expiry_height);
		ret
	}

	fn leaf_tx(&self, vtxo: &VtxoRequest) -> Transaction {
		let txout = TxOut {
			value: vtxo.amount,
			script_pubkey: vtxo.policy.script_pubkey(self.server_pubkey, self.exit_delta, self.expiry_height),
		};

		// We collect fees in rounds by the difference in value between the inputs and outputs which
		// is enforced by the round payment validation code. Therefore, we can leave fees set to
		// zero for the leaf tx.
		//
		// NB the leaf tx spends a hash-locked leaf output, not a covenant output,
		// so it is left unsigned until it is cosigned after the round.
		vtxo::create_exit_tx(OutPoint::null(), txout, None, Amount::ZERO)
	}

	/// Return transactions for all nodes from leaves to root.
	pub fn transactions(&self) -> Vec<Transaction> {
		let tree = Tree::new(self.nb_leaves());

		let mut txs = Vec::<Transaction>::with_capacity(tree.nb_nodes());
		for node in tree.iter() {
			let tx = if node.is_leaf() {
				self.leaf_tx(&self.vtxos[node.idx()].vtxo)
			} else {
				let mut buf = [None; tree::RADIX];
				for (idx, child) in node.children().enumerate() {
					let child = if let Some(spec) = self.vtxos.get(child) {
						ChildSpec::Leaf { spec }
					} else {
						ChildSpec::Internal {
							output_value: txs[child].output_value(),
							template_hash: txs[child].template_hash(0),
						}
					};
					buf[idx] = Some(child);
				}
				self.node_tx(buf.iter().filter_map(|x| *x))
			};
			txs.push(tx);
		};

		// set the prevouts
		if let Some(utxo) = self.utxo {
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

	/// Cache all transactions of this tree.
	///
	/// Panics if the funding utxo is not set.
	pub fn into_cached_tree(self) -> CachedVtxoTree {
		assert!(self.utxo.is_some(), "tree utxo must be set before caching");
		let txs = self.transactions();
		CachedVtxoTree { spec: self, txs }
	}
}

/// A finalized covenant VTXO tree, with all the transactions cached.
///
/// This is useful for cheap extraction of VTXO branches.
pub struct CachedVtxoTree {
	pub spec: VtxoTreeSpec,
	/// All txs in this tree, starting with the leaves, towards the root.
	pub txs: Vec<Transaction>,
}

impl CachedVtxoTree {
	/// The utxo that funds this tree.
	pub fn utxo(&self) -> OutPoint {
		self.spec.utxo.expect("cached tree always has utxo set")
	}

	/// Construct the exit branch starting from the root ending in the leaf.
	///
	/// Panics if `leaf_idx` is out of range.
	pub fn exit_branch(&self, leaf_idx: usize) -> Vec<&Transaction> {
		let tree = Tree::new(self.spec.nb_leaves());
		let mut ret = tree.iter_branch(leaf_idx)
			.map(|n| &self.txs[n.idx()])
			.collect::<Vec<_>>();
		ret.reverse();
		ret
	}

	pub fn nb_leaves(&self) -> usize {
		self.spec.nb_leaves()
	}

	pub fn nb_nodes(&self) -> usize {
		Tree::nb_nodes_for_leaves(self.spec.nb_leaves())
	}

	/// Get all final txs in this tree, starting with the leaves, towards the root.
	///
	/// The leaf transactions are unsigned and the node transactions carry
	/// their covenant witness.
	/// This is equivalent to `unsigned_leaf_txs` chained with `internal_node_txs`
	pub fn all_final_txs(&self) -> &[Transaction] {
		&self.txs
	}

	/// Returns all leaf transactions
	///
	/// These transactions aren't signed (yet)
	pub fn unsigned_leaf_txs(&self) -> &[Transaction] {
		&self.txs[..self.nb_leaves()]
	}

	/// Returns all internal node transactions
	///
	/// These transactions carry their covenant witness and are final
	pub fn internal_node_txs(&self) -> &[Transaction] {
		&self.txs[self.nb_leaves()..]
	}

	/// Build the genesis item for the given node tx and its output idx
	fn build_genesis_item_at(&self, tree: &Tree, node_idx: usize, output_idx: u8) -> GenesisItem {
		debug_assert_eq!(self.nb_leaves(), tree.nb_leaves(), "tree corresponds to self");
		debug_assert!(node_idx < tree.nb_nodes(), "Node index is in tree");

		let tx = self.txs.get(node_idx).expect("Each node has a tx");
		let other_outputs = tx.output.iter().enumerate()
			.filter(|(i, _)| *i != output_idx as usize) // Exclude this output
			.filter(|(_, out)| !out.is_p2a_fee_anchor())    // Exclude the fee-anchor
			.map(|(_, out)| out)
			.cloned()
			.collect();

		let node = tree.node_at(node_idx);

		let transition = if node.is_leaf() {
			debug_assert_eq!(output_idx, 0, "Leafs have a single output");
			let req = self.spec.vtxos.get(node_idx).expect("Every leaf has a spec");
			GenesisTransition::new_hash_locked_cosigned(
				req.vtxo.policy.user_pubkey(),
				None,
				MaybePreimage::Hash(req.unlock_hash),
			)
		} else {
			// the output this tx spends commits to this tx's template hash
			GenesisTransition::new_templatehash(tx.template_hash(0))
		};

		let fee_amount = Amount::ZERO;
		GenesisItem { transition, output_idx, other_outputs, fee_amount }
	}

	/// Construct the server vtxo at the given node index.
	///
	/// The index corresponds to the prevout of self.txs[index]
	///
	/// Panics if `node_idx` is out of range.
	fn build_internal_vtxo(&self, node_idx: usize) -> ServerVtxo<Full> {
		let tree = Tree::new(self.spec.nb_leaves());
		assert!(node_idx < tree.nb_nodes(), "node_idx out of range");

		let mut genesis = tree.iter_branch_with_output(node_idx)
			.map(|(idx, child_idx)| self.build_genesis_item_at(&tree, idx, child_idx as u8))
			.collect::<Vec<_>>();
		genesis.reverse();

		let node = tree.node_at(node_idx);
		let spec = &self.spec;
		let (point, amount) = match tree.parent_idx_of_with_sibling_idx(node_idx) {
			None => (self.utxo(), spec.total_required_value()),
			Some((parent_idx, child_idx)) => {
				let parent_tx = self.txs.get(parent_idx).expect("parent tx exists");
				let point = OutPoint::new(parent_tx.compute_txid(), child_idx as u32);
				(point, parent_tx.output[child_idx].value)
			}
		};

		let policy = if node.is_leaf() {
			let req = spec.vtxos.get(node_idx).expect("one vtxo request for every leaf");
			ServerVtxoPolicy::new_hark_leaf(req.vtxo.policy.user_pubkey(), req.unlock_hash)
		} else {
			let tx = self.txs.get(node_idx).expect("each node has a tx");
			ServerVtxoPolicy::new_templatehash_expiry(tx.template_hash(0))
		};

		ServerVtxo {
			policy,
			amount,
			expiry_height: self.spec.expiry_height,
			server_pubkey: self.spec.server_pubkey,
			exit_delta: self.spec.exit_delta,
			anchor_point: self.utxo(),
			genesis: Full { items: genesis },
			point,
		}
	}

	/// Construct the VTXO at the given leaf index.
	///
	/// Panics if `leaf_idx` is out of range.
	pub fn build_vtxo(&self, leaf_idx: usize) -> Vtxo<Full> {
		let req = self.spec.vtxos.get(leaf_idx).expect("index is not a leaf");

		let genesis = {
			let tree = Tree::new(self.spec.nb_leaves());
			let leaf = self.build_genesis_item_at(&tree, leaf_idx, 0);
			let internal = tree.iter_branch_with_output(leaf_idx)
				.map(|(node_idx, child_idx)| {
					self.build_genesis_item_at(&tree, node_idx, child_idx as u8)
				});

			let mut genesis = [leaf].into_iter().chain(internal).collect::<Vec<_>>();
			genesis.reverse();
			genesis
		};

		Vtxo {
			amount: req.vtxo.amount,
			expiry_height: self.spec.expiry_height,
			server_pubkey: self.spec.server_pubkey,
			exit_delta: self.spec.exit_delta,
			anchor_point: self.utxo(),
			genesis: Full { items: genesis },
			policy: req.vtxo.policy.clone(),
			point: {
				let leaf_tx = self.txs.get(leaf_idx).expect("leaf idx exists");
				OutPoint::new(leaf_tx.compute_txid(), 0)
			},
		}
	}

	/// Construct all internal ServerVtxos, each paired with the txid
	/// of the transaction that spends it.
	pub fn internal_vtxos(&self) -> impl Iterator<Item = (ServerVtxo<Full>, Txid)> + '_ {
		(0..self.nb_nodes()).map(|idx| {
			let vtxo = self.build_internal_vtxo(idx);
			let spending_txid = self.txs[idx].compute_txid();
			(vtxo, spending_txid)
		})
	}

	/// Construct all individual vtxos from this round.
	pub fn output_vtxos(&self) -> impl Iterator<Item = Vtxo<Full>> + ExactSizeIterator + '_ {
		(0..self.nb_leaves()).map(|idx| self.build_vtxo(idx))
	}

	pub fn spend_info(&self) -> impl Iterator<Item = (VtxoId, Txid)> + '_ {
		self.internal_vtxos()
			.map(|(vtxo, spending_txid)| (vtxo.id(), spending_txid))
	}
}

/// The serialization version of [VtxoTreeSpec].
///
/// NB the version bytes of the signed and the templatehash tree specs
/// share a single namespace, so that the leading byte can be used to
/// distinguish the tree type of an encoded tree spec. The signed
/// [crate::tree::signed::VtxoTreeSpec] uses 0x02 (and its
/// [crate::tree::signed::SignedVtxoTreeSpec] uses 0x01 and 0x02).
const TEMPLATEHASH_VTXO_TREE_SPEC_VERSION: u8 = 0x03;

impl ProtocolEncoding for VtxoTreeSpec {
	fn encode<W: io::Write + ?Sized>(&self, w: &mut W) -> Result<(), io::Error> {
		w.emit_u8(TEMPLATEHASH_VTXO_TREE_SPEC_VERSION)?;
		w.emit_u32(self.expiry_height)?;
		self.server_pubkey.encode(w)?;
		w.emit_u16(self.exit_delta)?;
		if let Some(utxo) = self.utxo {
			w.emit_u8(1)?;
			utxo.encode(w)?;
		} else {
			w.emit_u8(0)?;
		}
		LengthPrefixedVector::new(&self.vtxos).encode(w)?;
		Ok(())
	}

	fn decode<R: io::Read + ?Sized>(r: &mut R) -> Result<Self, ProtocolDecodingError> {
		let version = r.read_u8()?;

		if version != TEMPLATEHASH_VTXO_TREE_SPEC_VERSION {
			return Err(ProtocolDecodingError::invalid(format_args!(
				"invalid VtxoTreeSpec encoding version byte: {version:#x}",
			)));
		}

		let expiry_height = check_block_height(r.read_u32()?)
			.map_err(|e| ProtocolDecodingError::invalid_err(e, "expiry_height"))?;
		let server_pubkey = PublicKey::decode(r)?;
		let exit_delta = check_block_delta(r.read_u16()?)
			.map_err(|e| ProtocolDecodingError::invalid_err(e, "exit_delta"))?;
		let utxo = match r.read_u8()? {
			0 => None,
			1 => Some(ProtocolEncoding::decode(r)?),
			v => return Err(ProtocolDecodingError::invalid(format_args!(
				"unexpected byte for utxo option: {v:#x}",
			))),
		};
		let vtxos = LengthPrefixedVector::decode(r)?.into_inner();
		if vtxos.is_empty() {
			return Err(ProtocolDecodingError::invalid(
				"vtxo tree spec must have at least one leaf",
			));
		}
		Ok(VtxoTreeSpec { vtxos, expiry_height, server_pubkey, exit_delta, utxo })
	}
}


#[cfg(test)]
mod test {
	use std::collections::HashMap;
	use std::str::FromStr;

	use bitcoin::key::rand::Rng;
	use bitcoin::secp256k1::{self, rand, Keypair};
	use bitcoin::{absolute, transaction};
	use rand::SeedableRng;

	use crate::encode;
	use crate::test_util::{encoding_roundtrip, json_roundtrip};
	use crate::tree::signed::{LeafVtxoCosignContext, LeafVtxoCosignResponse, UnlockPreimage};
	use crate::vtxo::policy::{ServerVtxoPolicy, VtxoPolicy};

	use super::*;

	#[test]
	fn covenant_script_shape() {
		let hash = TemplateHash::from_byte_array([42; 32]);
		let script = covenant_script(hash);

		let mut expected = vec![0x20]; // OP_PUSHBYTES_32
		expected.extend_from_slice(&[42; 32]);
		expected.push(0xce); // OP_TEMPLATEHASH (OP_SUCCESS206)
		expected.push(0x87); // OP_EQUAL
		assert_eq!(script.as_bytes(), &expected);
	}

	/// Check that all txs only spend outputs of other txs in the tree and
	/// that all values add up.
	fn test_tree_amounts(spec: &VtxoTreeSpec, txs: &[Transaction]) {
		let map = txs.iter().map(|tx| (tx.compute_txid(), tx)).collect::<HashMap<_, _>>();

		// skip the root
		for (idx, tx) in txs.iter().take(txs.len().saturating_sub(1)).enumerate() {
			let input = tx.input.iter().map(|i| {
				let prev = i.previous_output;
				map.get(&prev.txid).expect(&format!("tx {} not found", prev.txid))
					.output[prev.vout as usize].value
			}).sum::<Amount>();
			let output = tx.output_value();
			assert_eq!(input, output, "tx #{idx}");
		}

		// check the root
		let root = txs.last().unwrap();
		assert_eq!(spec.total_required_value(), root.output_value());
	}

	#[test]
	fn covenant_vtxo_tree() {
		let secp = secp256k1::Secp256k1::new();
		let mut rand = rand::rngs::StdRng::seed_from_u64(42);
		let server_key = Keypair::new(&secp, &mut rand);

		for nb_leaves in [1, 2, 3, 4, 5, 10, 27] {
			let vtxos = (0..nb_leaves).map(|i| VtxoLeafSpec {
				vtxo: VtxoRequest {
					amount: Amount::from_sat(100_000 + i as u64),
					policy: VtxoPolicy::new_pubkey(Keypair::new(&secp, &mut rand).public_key()),
				},
				unlock_hash: sha256::Hash::from_byte_array(rand.r#gen()),
			}).collect::<Vec<_>>();

			let mut spec = VtxoTreeSpec::new(
				vtxos, server_key.public_key(), 101_000, 2016, None,
			);
			assert_eq!(spec.nb_leaves(), nb_leaves);
			encoding_roundtrip(&spec);

			#[derive(Debug, PartialEq, Serialize, Deserialize)]
			struct JsonVtxoTreeSpec {
				#[serde(with = "encode::serde")]
				pub spec: VtxoTreeSpec,
			}
			json_roundtrip(&JsonVtxoTreeSpec { spec: spec.clone() });

			let funding_txout = spec.funding_tx_txout();

			// Fixture guard: the funding scriptPubkey commits to the entire
			// tree (all template hashes, taproots and amounts), so any
			// consensus-affecting change to the tree construction will
			// change this value.
			if nb_leaves == 27 {
				assert_eq!(
					format!("{:x}", funding_txout.script_pubkey),
					"512033e33896b47e16c60e20d8480bdd48e7d24a2870547715f94e3264a00bf49852",
				);
			}

			let funding_tx = Transaction {
				version: transaction::Version::TWO,
				lock_time: absolute::LockTime::ZERO,
				input: vec![],
				output: vec![funding_txout.clone()],
			};
			spec.set_utxo(OutPoint::new(funding_tx.compute_txid(), 0));
			encoding_roundtrip(&spec);

			let txs = spec.transactions();
			assert_eq!(txs.len(), spec.nb_nodes());
			test_tree_amounts(&spec, &txs);

			// Check that every tx spends an output that commits to it:
			// leaf txs spend a hash-locked leaf output and internal node
			// txs spend a covenant output committing to their template hash.
			let tree = Tree::new(nb_leaves);
			for node in tree.iter() {
				let tx = &txs[node.idx()];
				let spent_spk = match tree.parent_idx_of_with_sibling_idx(node.idx()) {
					Some((parent, sibling)) => txs[parent].output[sibling].script_pubkey.clone(),
					None => funding_txout.script_pubkey.clone(),
				};
				let expected_spk = if node.is_leaf() {
					let leaf = &spec.vtxos[node.idx()];
					spec.leaf_taproot(leaf.vtxo.policy.user_pubkey(), leaf.unlock_hash)
						.script_pubkey()
				} else {
					covenant_taproot(tx.template_hash(0), spec.server_pubkey, spec.expiry_height)
						.script_pubkey()
				};
				assert_eq!(spent_spk, expected_spk, "node {}", node.idx());

				if node.is_leaf() {
					assert!(tx.input[0].witness.is_empty(), "leaf txs are unsigned");
				} else {
					let witness = covenant_spend_witness(
						tx.template_hash(0), spec.server_pubkey, spec.expiry_height,
					);
					assert_eq!(tx.input[0].witness, witness, "node {}", node.idx());
				}
			}

			// Assert all exit branches are valid chains.
			let cached = spec.into_cached_tree();
			for l in 0..nb_leaves {
				let exit = cached.exit_branch(l);
				let mut iter = exit.iter().enumerate().peekable();
				while let Some((i, cur)) = iter.next() {
					if let Some((_, next)) = iter.peek() {
						assert_eq!(next.input[0].previous_output.txid, cur.compute_txid(), "{}", i);
					}
				}
			}
		}
	}

	#[test]
	fn covenant_tree_vtxos() {
		let expiry = 100_000;
		let exit_delta = 24;

		let vtxo_key = Keypair::from_str("985247fb0ef008f8043b6be28add87710d42d482433ef287235bfe041ee6cc11").unwrap();
		let policy = VtxoPolicy::new_pubkey(vtxo_key.public_key());

		let server_key = Keypair::from_str("1fb316e653eec61de11c6b794636d230379509389215df1ceb520b65313e5426").unwrap();
		let server_pubkey = server_key.public_key();

		let unlock_preimage = rand::random::<UnlockPreimage>();
		let unlock_hash = sha256::Hash::hash(&unlock_preimage);

		// we test different number of nodes
		for nb_vtxos in [2, 3, 4, 5, 10, 50] {
			println!("building tree with {} vtxos", nb_vtxos);
			let vtxos = (0..nb_vtxos).map(|i| VtxoLeafSpec {
				vtxo: VtxoRequest {
					amount: Amount::from_sat(1000 * (i + 1)),
					policy: policy.clone(),
				},
				unlock_hash,
			}).collect::<Vec<_>>();

			let mut spec = VtxoTreeSpec::new(
				vtxos, server_pubkey, expiry, exit_delta, None,
			);

			let funding_tx = Transaction {
				version: transaction::Version::TWO,
				lock_time: absolute::LockTime::ZERO,
				input: vec![],
				output: vec![spec.funding_tx_txout()],
			};
			spec.set_utxo(OutPoint::new(funding_tx.compute_txid(), 0));
			let tree = spec.into_cached_tree();

			// finalize vtxos and check, mirroring the hArk leaf flow
			// of the signed tree
			for mut vtxo in tree.output_vtxos() {
				{
					// check that with just the preimage, the VTXO is not valid
					let mut with_preimage = vtxo.clone();
					assert!(with_preimage.provide_unlock_preimage(unlock_preimage));
					assert!(with_preimage.validate(&funding_tx).is_err());
				}

				let (ctx, req) = LeafVtxoCosignContext::new(&vtxo, &funding_tx, &vtxo_key);
				let cosign = LeafVtxoCosignResponse::new_cosign(&req, &vtxo, &funding_tx, &server_key);
				assert!(ctx.finalize(&mut vtxo, cosign));

				// We still miss the preimage. But the tree should be valid
				assert!(!vtxo.has_all_witnesses());
				vtxo.validate_unsigned(&funding_tx).expect("Tree is valid if we ignore sigs");
				vtxo.validate(&funding_tx).expect_err("The signature check must fail");

				assert!(vtxo.provide_unlock_preimage(unlock_preimage));

				assert!(vtxo.has_all_witnesses());
				vtxo.validate(&funding_tx).expect("should be valid");

				encoding_roundtrip(&vtxo);

				vtxo.invalidate_final_sig();
				assert!(vtxo.has_all_witnesses(), "still has all witnesses, just an invalid one");
				vtxo.validate_unsigned(&funding_tx).expect("unsigned still valid");
				vtxo.validate(&funding_tx).expect_err("but not fully valid anymore");
			}

			for (idx, (vtxo, _spending_txid)) in tree.internal_vtxos().enumerate() {
				// Verify transactions with consensus checks.
				//
				// NB stock consensus code treats OP_TEMPLATEHASH as an
				// OP_SUCCESS, so covenant script execution passes vacuously,
				// but this does verify the taproot control blocks. The
				// covenant semantics themselves are checked by validate().
				let mut prev_txout = funding_tx.output[vtxo.chain_anchor().vout as usize].clone();
				for item in vtxo.transactions() {
					crate::test_util::verify_tx(&[prev_txout], 0, &item.tx)
						.expect("Invalid transaction");
					prev_txout = item.tx.output[item.output_idx].clone();
				}

				// Covenant transitions need no signatures, so internal
				// vtxos validate fully right away.
				vtxo.validate(&funding_tx).expect("internal vtxo should be valid");

				encoding_roundtrip(&vtxo);

				// Verify the policies
				if idx < nb_vtxos as usize {
					assert!(matches!(vtxo.policy(), ServerVtxoPolicy::HarkLeaf(_)));
				} else {
					assert!(matches!(vtxo.policy(), ServerVtxoPolicy::TemplateHashExpiry(_)));
				}
			}
		}
	}

	#[test]
	fn covenant_template_hash_mismatch_is_rejected() {
		let secp = secp256k1::Secp256k1::new();
		let mut rand = rand::rngs::StdRng::seed_from_u64(43);
		let server_key = Keypair::new(&secp, &mut rand);

		let vtxos = (0..4).map(|_| VtxoLeafSpec {
			vtxo: VtxoRequest {
				amount: Amount::from_sat(100_000),
				policy: VtxoPolicy::new_pubkey(Keypair::new(&secp, &mut rand).public_key()),
			},
			unlock_hash: sha256::Hash::from_byte_array(rand.r#gen()),
		}).collect::<Vec<_>>();

		let mut spec = VtxoTreeSpec::new(vtxos, server_key.public_key(), 101_000, 2016, None);
		let funding_tx = Transaction {
			version: transaction::Version::TWO,
			lock_time: absolute::LockTime::ZERO,
			input: vec![],
			output: vec![spec.funding_tx_txout()],
		};
		spec.set_utxo(OutPoint::new(funding_tx.compute_txid(), 0));
		let tree = spec.into_cached_tree();

		let vtxo = tree.build_vtxo(0);
		vtxo.validate_unsigned(&funding_tx).expect("untampered vtxo is structurally valid");

		// Corrupting the template hash of any covenant transition must
		// invalidate the VTXO, even without checking signatures.
		let nb_covenant_items = vtxo.genesis.items.iter()
			.filter(|i| matches!(i.transition, GenesisTransition::TemplateHash(_)))
			.count();
		assert!(nb_covenant_items > 0, "vtxo has covenant transitions");
		for idx in 0..vtxo.genesis.items.len() {
			let mut vtxo = vtxo.clone();
			match &mut vtxo.genesis.items[idx].transition {
				GenesisTransition::TemplateHash(inner) => {
					inner.template_hash = TemplateHash::from_byte_array([0; 32]);
				},
				_ => continue,
			}
			assert!(vtxo.validate_unsigned(&funding_tx).is_err(),
				"tampered covenant transition {idx} must be rejected");
		}
	}

	#[test]
	fn vtxo_leaf_spec_encoding() {
		let pk: PublicKey = "020aceb65eed0ee5c512d3718e6f4bd868a7efb58ede7899ffd9bcba09555d4eb8".parse().unwrap();
		let hash = sha256::Hash::from_str("4bf5122f344554c53bde2ebb8cd2b7e3d1600ad631c385a5d7cce23c7785459a").unwrap();

		let spec = VtxoLeafSpec {
			vtxo: VtxoRequest {
				amount: Amount::from_sat(100_000),
				policy: VtxoPolicy::new_pubkey(pk),
			},
			unlock_hash: hash,
		};
		encoding_roundtrip(&spec);
	}

	#[test]
	fn vtxo_tree_spec_rejects_empty_vtxos() {
		let pk: PublicKey = "020aceb65eed0ee5c512d3718e6f4bd868a7efb58ede7899ffd9bcba09555d4eb8"
			.parse().unwrap();
		let hash = sha256::Hash::from_str(
			"4bf5122f344554c53bde2ebb8cd2b7e3d1600ad631c385a5d7cce23c7785459a",
		).unwrap();

		// Build a valid spec and verify it roundtrips.
		let leaf = VtxoLeafSpec {
			vtxo: VtxoRequest {
				amount: Amount::from_sat(100_000),
				policy: VtxoPolicy::new_pubkey(pk),
			},
			unlock_hash: hash,
		};
		let spec = VtxoTreeSpec::new(vec![leaf], pk, 100_000, 2016, None);
		encoding_roundtrip(&spec);

		// Empty the vtxos and verify decode rejects it.
		let empty_spec = VtxoTreeSpec { vtxos: vec![], ..spec };
		let buf = empty_spec.serialize();
		let err = VtxoTreeSpec::deserialize(&buf)
			.expect_err("decoding a VtxoTreeSpec with zero vtxos must fail");
		let msg = err.to_string();
		assert!(msg.contains("at least one leaf"), "unexpected error message: {msg}");
	}
}
