# FeeInfo

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**fee_rate_kwu** | **i64** | This is the effective fee rate of the transaction (including CPFP ancestors). | 
**total_fee_sat** | **i64** | This is the sum of each unconfirmed ancestor's fee amount and the fee of the transaction being queried. To replace this transaction, you must add this amount to value of `mintxrelayfee` (typically 0.1 sat/vB) multiplied by the weight of the replacement transaction. | 

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)


