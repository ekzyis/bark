# Bark.OpenApi.Model.ArkInfo

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**HtlcExpiryDelta** | **int** |  | 
**HtlcSendExpiryDelta** | **int** |  | 
**LnReceiveAntiDosRequired** | **bool** | Indicates whether the Ark server requires clients to either provide a VTXO ownership proof, or a lightning receive token when preparing a lightning claim. | 
**MaxArkoorDepth** | **int** | Maximum number of OOR transition after VTXO tree leaf | 
**MaxUserInvoiceCltvDelta** | **int** | Maximum CLTV delta server will allow clients to request an invoice generation with. | 
**MaxVtxoAmount** | **long** | Maximum amount of a VTXO | 
**MinBoardAmountSat** | **long** | Minimum amount for a board the server will cosign | 
**NbRoundNonces** | **int** | Number of nonces per round | 
**Network** | **string** | The bitcoin network the server operates on | 
**OffboardFeerateSatPerKvb** | **long** | offboard feerate in sat per kvb | 
**RequiredBoardConfirmations** | **int** | The number of confirmations required to register a board vtxo | 
**RoundInterval** | **string** | The interval between each round | 
**ServerPubkey** | **string** | The Ark server pubkey | 
**VtxoExitDelta** | **int** |  | 
**VtxoExpiryDelta** | **int** |  | 

[[Back to Model list]](../../README.md#documentation-for-models) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to README]](../../README.md)

