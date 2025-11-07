# UtxoInfo

Struct representing information about an Unspent Transaction Output (UTXO).  This structure provides details about a UTXO, which includes the outpoint (transaction ID and index), the associated amount in satoshis, and the block height at which the transaction was confirmed (if available).  # Serde Behavior  * The `amount` field is serialized and deserialized with a custom function from the `bitcoin`   crate that ensures the value is interpreted as satoshis with the name `amount_sat`.

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**amount_sat** | **number** | The value of the UTXO in satoshis. | [default to undefined]
**confirmation_height** | **number** | An optional field that specifies the block height at which the transaction was confirmed. If the transaction is unconfirmed, this value will be &#x60;None&#x60;. | [optional] [default to undefined]
**outpoint** | **string** | Contains the reference to the specific transaction output via transaction ID and index. | [default to undefined]

## Example

```typescript
import { UtxoInfo } from '@second-tech/bark-openapi';

const instance: UtxoInfo = {
    amount_sat,
    confirmation_height,
    outpoint,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
