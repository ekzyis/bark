# ExitClaimVtxosRequest


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**destination** | **string** | The destination Bitcoin address | [default to undefined]
**fee_rate** | **number** | Sets the desired fee-rate in sats/kvB to use broadcasting exit transactions | [optional] [default to undefined]
**vtxos** | **Array&lt;string&gt;** | The ID of an exited VTXO to be claimed | [default to undefined]

## Example

```typescript
import { ExitClaimVtxosRequest } from '@second-tech/bark-openapi';

const instance: ExitClaimVtxosRequest = {
    destination,
    fee_rate,
    vtxos,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
