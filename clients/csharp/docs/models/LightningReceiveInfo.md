# Bark.OpenApi.Model.LightningReceiveInfo

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**Invoice** | **string** | The invoice string | 
**PaymentHash** | **string** | The payment hash linked to the lightning receive info | 
**PaymentPreimage** | **string** | The payment preimage linked to the lightning receive info | 
**HtlcVtxos** | [**List&lt;WalletVtxoInfo&gt;**](WalletVtxoInfo.md) | The HTLC VTXOs granted by the server for the lightning receive  Only present if the lightning HTLC has been received by the server. | 
**PreimageRevealedAt** | **DateTime** | The timestamp at which the preimage was revealed | [optional] 

[[Back to Model list]](../../README.md#documentation-for-models) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to README]](../../README.md)

