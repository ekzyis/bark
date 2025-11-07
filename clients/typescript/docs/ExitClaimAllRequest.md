# ExitClaimAllRequest


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**destination** | **string** | The destination Bitcoin address | [default to undefined]
**fee_rate** | **number** | Sets the desired fee-rate in sats/kvB to use broadcasting exit transactions | [optional] [default to undefined]

## Example

```typescript
import { ExitClaimAllRequest } from '@second-tech/bark-openapi';

const instance: ExitClaimAllRequest = {
    destination,
    fee_rate,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
