# OffboardVtxosRequest


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**address** | **string** | Optional Bitcoin address to send to. If not provided, uses the onchain wallet\&#39;s address | [optional] [default to undefined]
**vtxos** | **Array&lt;string&gt;** | List of VTXO IDs to offboard | [default to undefined]

## Example

```typescript
import { OffboardVtxosRequest } from '@second-tech/bark-openapi';

const instance: OffboardVtxosRequest = {
    address,
    vtxos,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
