# LightningReceiveInfo


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**htlc_vtxos** | [**Array&lt;WalletVtxoInfo&gt;**](WalletVtxoInfo.md) | The HTLC VTXOs granted by the server for the lightning receive  Only present if the lightning HTLC has been received by the server. | [default to undefined]
**invoice** | **string** | The invoice string | [default to undefined]
**payment_hash** | **string** | The payment hash linked to the lightning receive info | [default to undefined]
**payment_preimage** | **string** | The payment preimage linked to the lightning receive info | [default to undefined]
**preimage_revealed_at** | **string** | The timestamp at which the preimage was revealed | [optional] [default to undefined]

## Example

```typescript
import { LightningReceiveInfo } from '@second-tech/bark-openapi';

const instance: LightningReceiveInfo = {
    htlc_vtxos,
    invoice,
    payment_hash,
    payment_preimage,
    preimage_revealed_at,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
