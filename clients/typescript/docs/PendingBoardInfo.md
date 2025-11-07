# PendingBoardInfo

Describes a completed transition of funds from onchain to offchain.

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**funding_tx** | [**TransactionInfo**](TransactionInfo.md) | The funding transaction. This is the transaction that has to be confirmed onchain for the board to succeed. | [default to undefined]
**vtxos** | [**Array&lt;WalletVtxoInfo&gt;**](WalletVtxoInfo.md) | The info for each [ark::Vtxo] that was created in this board.  Currently, this is always a vector of length 1 | [default to undefined]

## Example

```typescript
import { PendingBoardInfo } from '@second-tech/bark-openapi';

const instance: PendingBoardInfo = {
    funding_tx,
    vtxos,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
