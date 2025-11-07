# ExitProgressRequest


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**fee_rate** | **number** | Sets the desired fee-rate in sats/kvB to use broadcasting exit transactions | [optional] [default to undefined]
**wait** | **boolean** | Wait until the exit is completed | [optional] [default to undefined]

## Example

```typescript
import { ExitProgressRequest } from '@second-tech/bark-openapi';

const instance: ExitProgressRequest = {
    fee_rate,
    wait,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
