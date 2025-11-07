# ExitListRequest


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**history** | **boolean** | Whether to include the detailed history of the exit process | [optional] [default to undefined]
**transactions** | **boolean** | Whether to include the exit transactions and their CPFP children | [optional] [default to undefined]

## Example

```typescript
import { ExitListRequest } from '@second-tech/bark-openapi';

const instance: ExitListRequest = {
    history,
    transactions,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
