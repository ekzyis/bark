# ExitTxOrigin


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**confirmed_in** | **string** |  | [default to undefined]
**type** | **string** |  | [default to undefined]
**fee_rate_kwu** | **number** | This is the effective fee rate of the transaction (including CPFP ancestors) | [default to undefined]
**total_fee** | **number** | This includes the fees of the CPFP ancestors | [default to undefined]

## Example

```typescript
import { ExitTxOrigin } from '@second-tech/bark-openapi';

const instance: ExitTxOrigin = {
    confirmed_in,
    type,
    fee_rate_kwu,
    total_fee,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
