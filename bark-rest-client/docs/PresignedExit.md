# PresignedExit

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**fee_info** | Option<[**models::FeeInfo**](FeeInfo.md)> | Total fee committed by this exit's children, over the combined weight of its packages. Present exactly when `status` is `fully-signed`. | [optional]
**status** | [**models::PresignedExitStatus**](PresignedExitStatus.md) |  | 
**transactions** | [**Vec<models::PresignedExitPackage>**](PresignedExitPackage.md) | The packages still needing broadcast, in order. Omits transactions already confirmed and those listed under an earlier exit in the same result (shared ancestry). | 
**vtxo_id** | **String** |  | 

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)


