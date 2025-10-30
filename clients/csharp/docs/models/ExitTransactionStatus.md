# Bark.OpenApi.Model.ExitTransactionStatus

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**State** | [**ExitState**](ExitState.md) | The current state of the exit transaction | 
**VtxoId** | **string** | The ID of the VTXO that is being unilaterally exited | 
**History** | [**List&lt;ExitState&gt;**](ExitState.md) | The history of each state the exit transaction has gone through | [optional] 
**Transactions** | [**List&lt;ExitTransactionPackage&gt;**](ExitTransactionPackage.md) | Each exit transaction package required for the unilateral exit | [optional] 

[[Back to Model list]](../../README.md#documentation-for-models) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to README]](../../README.md)

