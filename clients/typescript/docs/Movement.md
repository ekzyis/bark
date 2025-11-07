# Movement


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**created_at** | **string** | Movement date | [default to undefined]
**fees** | **number** | Fees paid for the movement | [default to undefined]
**id** | **number** |  | [default to undefined]
**receives** | [**Array&lt;VtxoInfo&gt;**](VtxoInfo.md) | Received VTXOs from this movement | [default to undefined]
**recipients** | [**Array&lt;RecipientInfo&gt;**](RecipientInfo.md) | External recipients of the movement | [default to undefined]
**spends** | [**Array&lt;VtxoInfo&gt;**](VtxoInfo.md) | wallet\&#39;s VTXOs spent in this movement | [default to undefined]

## Example

```typescript
import { Movement } from '@second-tech/bark-openapi';

const instance: Movement = {
    created_at,
    fees,
    id,
    receives,
    recipients,
    spends,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
