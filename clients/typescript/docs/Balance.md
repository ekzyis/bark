# Balance


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**pending_board_sat** | **number** |  | [default to undefined]
**pending_exit_sat** | **number** |  | [optional] [default to undefined]
**pending_in_round_sat** | **number** |  | [default to undefined]
**pending_lightning_receive** | [**LightningReceiveBalance**](LightningReceiveBalance.md) |  | [default to undefined]
**pending_lightning_send_sat** | **number** |  | [default to undefined]
**spendable_sat** | **number** |  | [default to undefined]

## Example

```typescript
import { Balance } from '@second-tech/bark-openapi';

const instance: Balance = {
    pending_board_sat,
    pending_exit_sat,
    pending_in_round_sat,
    pending_lightning_receive,
    pending_lightning_send_sat,
    spendable_sat,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
