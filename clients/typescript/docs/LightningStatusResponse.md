# LightningStatusResponse


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**invoice** | **string** | The invoice that was paid | [default to undefined]
**payment_hash** | **string** | The payment hash of the invoice | [default to undefined]
**payment_preimage** | **string** | The preimage that was used to pay the invoice | [default to undefined]
**preimage_revealed_at** | **string** | The time the preimage was revealed | [optional] [default to undefined]

## Example

```typescript
import { LightningStatusResponse } from '@second-tech/bark-openapi';

const instance: LightningStatusResponse = {
    invoice,
    payment_hash,
    payment_preimage,
    preimage_revealed_at,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
