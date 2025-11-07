# ExitStatusRequest


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**history** | **boolean** | Whether to include the detailed history of the exit process | [optional] [default to undefined]
**transactions** | **boolean** | Whether to include the exit transactions and their CPFP children | [optional] [default to undefined]
**vtxo** | **string** | The VTXO to check the exit status of | [default to undefined]

## Example

```typescript
import { ExitStatusRequest } from '@second-tech/bark-openapi';

const instance: ExitStatusRequest = {
    history,
    transactions,
    vtxo,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
