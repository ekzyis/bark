# ChildTransactionInfo

Represents a child transaction for an exit transaction package with information about the origin of the transaction

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**info** | [**TransactionInfo**](TransactionInfo.md) |  | [default to undefined]
**origin** | [**ExitTxOrigin**](ExitTxOrigin.md) |  | [default to undefined]

## Example

```typescript
import { ChildTransactionInfo } from '@second-tech/bark-openapi';

const instance: ChildTransactionInfo = {
    info,
    origin,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
