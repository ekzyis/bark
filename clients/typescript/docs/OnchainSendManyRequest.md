# OnchainSendManyRequest


## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**destinations** | **Array&lt;string&gt;** | List of destinations in format \&quot;address:amount\&quot; | [default to undefined]
**immediate** | **boolean** | Sends the transaction immediately instead of waiting | [optional] [default to undefined]

## Example

```typescript
import { OnchainSendManyRequest } from '@second-tech/bark-openapi';

const instance: OnchainSendManyRequest = {
    destinations,
    immediate,
};
```

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)
