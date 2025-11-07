# ExitTxStatus


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**type** | **string** |  | [default to undefined]
**txids** | **Array&lt;string&gt;** |  | [default to undefined]
**min_fee** | **number** |  | [default to undefined]
**min_fee_rate_kwu** | **number** |  | [default to undefined]
**child_txid** | **string** |  | [default to undefined]
**origin** | [**ExitTxOrigin**](ExitTxOrigin.md) |  | [default to undefined]
**block** | **string** |  | [default to undefined]

## Example

```typescript
import { ExitTxStatus } from '@second-tech/bark-openapi';

const instance: ExitTxStatus = {
    type,
    txids,
    min_fee,
    min_fee_rate_kwu,
    child_txid,
    origin,
    block,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
