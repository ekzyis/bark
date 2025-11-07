# ExitTransactionPackage


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**child** | [**ChildTransactionInfo**](ChildTransactionInfo.md) | The child transaction used to spend, and thus confirm, the exit anchor output | [optional] [default to undefined]
**exit** | [**TransactionInfo**](TransactionInfo.md) | The actual unilateral exit transaction containing an anchor output and a spendable amount | [default to undefined]

## Example

```typescript
import { ExitTransactionPackage } from '@second-tech/bark-openapi';

const instance: ExitTransactionPackage = {
    child,
    exit,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
