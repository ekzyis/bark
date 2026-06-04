# RemainingExitTransactions

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**rbf_requirement** | Option<[**models::RbfRequirement**](RbfRequirement.md)> | If set, an existing CPFP child for the first transaction in `transactions` is already in the mempool; a replacement must satisfy these constraints to evict it via RBF. | [optional]
**transactions** | [**Vec<models::TransactionInfo>**](TransactionInfo.md) | Each transaction in this list needs a TRUC child that spends its anchor output, broadcast in order. Empty if the exit chain is fully confirmed (or hasn't reached the broadcast phase yet). | 
**vtxo_id** | **String** | The ID of the VTXO being exited. | 

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)


