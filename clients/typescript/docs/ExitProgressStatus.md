# ExitProgressStatus


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**error** | [**ExitError**](ExitError.md) | Any error that occurred during the exit process | [optional] [default to undefined]
**state** | [**ExitState**](ExitState.md) | The current state of the exit transaction | [default to undefined]
**vtxo_id** | **string** | The ID of the VTXO that is being unilaterally exited | [default to undefined]

## Example

```typescript
import { ExitProgressStatus } from '@second-tech/bark-openapi';

const instance: ExitProgressStatus = {
    error,
    state,
    vtxo_id,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
