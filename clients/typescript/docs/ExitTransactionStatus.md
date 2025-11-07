# ExitTransactionStatus


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**history** | [**Array&lt;ExitState&gt;**](ExitState.md) | The history of each state the exit transaction has gone through | [optional] [default to undefined]
**state** | [**ExitState**](ExitState.md) | The current state of the exit transaction | [default to undefined]
**transactions** | [**Array&lt;ExitTransactionPackage&gt;**](ExitTransactionPackage.md) | Each exit transaction package required for the unilateral exit | [optional] [default to undefined]
**vtxo_id** | **string** | The ID of the VTXO that is being unilaterally exited | [default to undefined]

## Example

```typescript
import { ExitTransactionStatus } from '@second-tech/bark-openapi';

const instance: ExitTransactionStatus = {
    history,
    state,
    transactions,
    vtxo_id,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
