# \OnchainApi

All URIs are relative to *http://localhost*

Method | HTTP request | Description
------------- | ------------- | -------------
[**onchain_address**](OnchainApi.md#onchain_address) | **GET** /api/v1/onchain/address | 
[**onchain_balance**](OnchainApi.md#onchain_balance) | **GET** /api/v1/onchain/balance | 
[**onchain_drain**](OnchainApi.md#onchain_drain) | **POST** /api/v1/onchain/drain | 
[**onchain_send**](OnchainApi.md#onchain_send) | **POST** /api/v1/onchain/send | 
[**onchain_send_many**](OnchainApi.md#onchain_send_many) | **POST** /api/v1/onchain/send-many | 
[**onchain_transactions**](OnchainApi.md#onchain_transactions) | **GET** /api/v1/onchain/transactions | 
[**onchain_utxos**](OnchainApi.md#onchain_utxos) | **GET** /api/v1/onchain/utxos | 



## onchain_address

> models::Address onchain_address()


### Parameters

This endpoint does not need any parameter.

### Return type

[**models::Address**](Address.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: Not defined
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## onchain_balance

> models::OnchainBalance onchain_balance(no_sync)


### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**no_sync** | Option<**bool**> | Skip syncing before computing balance |  |

### Return type

[**models::OnchainBalance**](OnchainBalance.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: Not defined
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## onchain_drain

> models::Send onchain_drain(onchain_drain_request)


### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**onchain_drain_request** | [**OnchainDrainRequest**](OnchainDrainRequest.md) |  | [required] |

### Return type

[**models::Send**](Send.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: application/json
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## onchain_send

> models::Send onchain_send(onchain_send_request)


### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**onchain_send_request** | [**OnchainSendRequest**](OnchainSendRequest.md) |  | [required] |

### Return type

[**models::Send**](Send.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: application/json
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## onchain_send_many

> models::Send onchain_send_many(onchain_send_many_request)


### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**onchain_send_many_request** | [**OnchainSendManyRequest**](OnchainSendManyRequest.md) |  | [required] |

### Return type

[**models::Send**](Send.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: application/json
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## onchain_transactions

> onchain_transactions(no_sync)


### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**no_sync** | Option<**bool**> | Skip syncing before fetching transactions |  |

### Return type

 (empty response body)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: Not defined
- **Accept**: Not defined

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## onchain_utxos

> Vec<models::VecInner> onchain_utxos(no_sync)


### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**no_sync** | Option<**bool**> | Skip syncing before fetching UTXOs |  |

### Return type

[**Vec<models::VecInner>**](Vec_inner.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: Not defined
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

