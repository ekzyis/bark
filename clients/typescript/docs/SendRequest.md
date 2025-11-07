# SendRequest


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**amount_sat** | **number** | The amount to send (in satoshis). Optional for bolt11 invoices | [optional] [default to undefined]
**comment** | **string** | An optional comment, only supported when paying to lightning addresses | [optional] [default to undefined]
**destination** | **string** | The destination can be an Ark address, a BOLT11-invoice, LNURL or a lightning address | [default to undefined]

## Example

```typescript
import { SendRequest } from '@second-tech/bark-openapi';

const instance: SendRequest = {
    amount_sat,
    comment,
    destination,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
