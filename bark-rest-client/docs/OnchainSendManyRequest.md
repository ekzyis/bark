# OnchainSendManyRequest

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**destinations** | **Vec<String>** | List of destinations in format \"address:amount\" | 
**fee_rate** | Option<**i64**> | Sets the desired fee-rate in sats/kvB. If not provided, the current estimate is used, failing if it exceeds the configured max fee rate | [optional]
**immediate** | Option<**bool**> | Sends the transaction immediately instead of waiting | [optional]

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)


