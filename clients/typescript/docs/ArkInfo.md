# ArkInfo


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**htlc_expiry_delta** | **number** |  | [default to undefined]
**htlc_send_expiry_delta** | **number** |  | [default to undefined]
**ln_receive_anti_dos_required** | **boolean** | Indicates whether the Ark server requires clients to either provide a VTXO ownership proof, or a lightning receive token when preparing a lightning claim. | [default to undefined]
**max_arkoor_depth** | **number** | Maximum number of OOR transition after VTXO tree leaf | [default to undefined]
**max_user_invoice_cltv_delta** | **number** | Maximum CLTV delta server will allow clients to request an invoice generation with. | [default to undefined]
**max_vtxo_amount** | **number** | Maximum amount of a VTXO | [default to undefined]
**min_board_amount_sat** | **number** | Minimum amount for a board the server will cosign | [default to undefined]
**nb_round_nonces** | **number** | Number of nonces per round | [default to undefined]
**network** | **string** | The bitcoin network the server operates on | [default to undefined]
**offboard_feerate_sat_per_kvb** | **number** | offboard feerate in sat per kvb | [default to undefined]
**required_board_confirmations** | **number** | The number of confirmations required to register a board vtxo | [default to undefined]
**round_interval** | **string** | The interval between each round | [default to undefined]
**server_pubkey** | **string** | The Ark server pubkey | [default to undefined]
**vtxo_exit_delta** | **number** |  | [default to undefined]
**vtxo_expiry_delta** | **number** |  | [default to undefined]

## Example

```typescript
import { ArkInfo } from '@second-tech/bark-openapi';

const instance: ArkInfo = {
    htlc_expiry_delta,
    htlc_send_expiry_delta,
    ln_receive_anti_dos_required,
    max_arkoor_depth,
    max_user_invoice_cltv_delta,
    max_vtxo_amount,
    min_board_amount_sat,
    nb_round_nonces,
    network,
    offboard_feerate_sat_per_kvb,
    required_board_confirmations,
    round_interval,
    server_pubkey,
    vtxo_exit_delta,
    vtxo_expiry_delta,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
