# ExitProgressResponse


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**claimable_height** | **number** | Block height at which all exit outputs will be spendable | [optional] [default to undefined]
**done** | **boolean** | Whether all transactions have been confirmed | [default to undefined]
**exits** | [**Array&lt;ExitProgressStatus&gt;**](ExitProgressStatus.md) | Status of each pending exit transaction | [default to undefined]

## Example

```typescript
import { ExitProgressResponse } from '@second-tech/bark-openapi';

const instance: ExitProgressResponse = {
    claimable_height,
    done,
    exits,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
