# ExitState

A utility type to wrap ExitState children so they can be easily serialized. This also helps with debugging a lot!

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**tip_height** | **number** |  | [default to undefined]
**type** | **string** |  | [default to undefined]
**transactions** | [**Array&lt;ExitTx&gt;**](ExitTx.md) |  | [default to undefined]
**claimable_height** | **number** |  | [default to undefined]
**confirmed_block** | **string** |  | [default to undefined]
**claimable_since** | **string** |  | [default to undefined]
**last_scanned_block** | **string** |  | [default to undefined]
**claim_txid** | **string** |  | [default to undefined]
**block** | **string** |  | [default to undefined]
**txid** | **string** |  | [default to undefined]

## Example

```typescript
import { ExitState } from '@second-tech/bark-openapi';

const instance: ExitState = {
    tip_height,
    type,
    transactions,
    claimable_height,
    confirmed_block,
    claimable_since,
    last_scanned_block,
    claim_txid,
    block,
    txid,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
