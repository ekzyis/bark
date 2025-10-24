# ArkInfo

## Properties

Name | Type | Description | Notes
------------ | ------------- | ------------- | -------------
**htlc_send_expiry_delta** | **i32** | The number of blocks after which an HTLC-send VTXO expires once granted. | 
**max_arkoor_depth** | **i32** | Maximum number of OOR transition after VTXO tree leaf | 
**max_vtxo_amount** | Option<**i64**> | Maximum amount of a VTXO | 
**nb_round_nonces** | **i32** | Number of nonces per round | 
**network** | **String** | The bitcoin network the server operates on | 
**required_board_confirmations** | **i32** | The number of confirmations required to register a board vtxo | 
**round_interval** | **String** | The interval between each round | 
**server_pubkey** | **String** | The Ark server pubkey | 
**vtxo_exit_delta** | **i32** | Delta between exit confirmation and coins becoming spendable | 
**vtxo_expiry_delta** | **i32** | Expiration delta of the VTXO | 

[[Back to Model list]](../README.md#documentation-for-models) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to README]](../README.md)


