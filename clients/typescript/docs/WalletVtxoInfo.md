# WalletVtxoInfo

Same as [VtxoInfo], but with the current VTXO state.

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**amount_sat** | **number** |  | [default to undefined]
**arkoor_depth** | **number** |  | [default to undefined]
**chain_anchor** | **string** |  | [default to undefined]
**exit_delta** | **number** |  | [default to undefined]
**exit_depth** | **number** |  | [default to undefined]
**expiry_height** | **number** |  | [default to undefined]
**id** | **string** |  | [default to undefined]
**policy_type** | **string** |  | [default to undefined]
**server_pubkey** | **string** |  | [default to undefined]
**user_pubkey** | **string** |  | [default to undefined]
**state** | **string** |  | [default to undefined]

## Example

```typescript
import { WalletVtxoInfo } from '@second-tech/bark-openapi';

const instance: WalletVtxoInfo = {
    amount_sat,
    arkoor_depth,
    chain_anchor,
    exit_delta,
    exit_depth,
    expiry_height,
    id,
    policy_type,
    server_pubkey,
    user_pubkey,
    state,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
