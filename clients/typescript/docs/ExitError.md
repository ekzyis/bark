# ExitError


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**error** | **string** |  | [default to undefined]
**txid** | **string** |  | [default to undefined]
**type** | **string** |  | [default to undefined]
**height** | **number** |  | [default to undefined]
**needed** | **number** |  | [default to undefined]
**output** | **number** |  | [default to undefined]
**vtxo** | **string** |  | [default to undefined]
**vtxo_id** | **string** |  | [default to undefined]
**dust** | **number** |  | [default to undefined]
**available** | **number** |  | [default to undefined]
**balance** | **number** |  | [default to undefined]
**fee_rate_kwu** | **number** |  | [default to undefined]
**total_fee** | **number** |  | [default to undefined]
**status** | [**ExitTxStatus**](ExitTxStatus.md) |  | [default to undefined]

## Example

```typescript
import { ExitError } from '@second-tech/bark-openapi';

const instance: ExitError = {
    error,
    txid,
    type,
    height,
    needed,
    output,
    vtxo,
    vtxo_id,
    dust,
    available,
    balance,
    fee_rate_kwu,
    total_fee,
    status,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
