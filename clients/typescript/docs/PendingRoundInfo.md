# PendingRoundInfo


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**attempt_seq** | **number** | Attempt sequence number within the round, if known | [optional] [default to undefined]
**id** | **number** | Unique identifier for the round | [default to undefined]
**kind** | **string** | Discriminant of the round state | [default to undefined]
**round_seq** | **number** | Round sequence number, if known | [optional] [default to undefined]
**round_txid** | **string** | The round transaction id, if already assigned | [default to undefined]

## Example

```typescript
import { PendingRoundInfo } from '@second-tech/bark-openapi';

const instance: PendingRoundInfo = {
    attempt_seq,
    id,
    kind,
    round_seq,
    round_txid,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
