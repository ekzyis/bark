# \LightningApi

All URIs are relative to *http://localhost*

Method | HTTP request | Description
------------- | ------------- | -------------
[**generate_lightning_invoice**](LightningApi.md#generate_lightning_invoice) | **POST** /api/v1/lightning/receives/invoice | 
[**get_lightning_invoice_by_identifier**](LightningApi.md#get_lightning_invoice_by_identifier) | **GET** /api/v1/lightning/receives/invoices/{identifier} | 
[**lightning_invoices**](LightningApi.md#lightning_invoices) | **GET** /api/v1/lightning/receives/invoices | 
[**lightning_pay**](LightningApi.md#lightning_pay) | **POST** /api/v1/lightning/pay | 



## generate_lightning_invoice

> models::InvoiceInfo generate_lightning_invoice(lightning_invoice_request)


Generates a new lightning invoice with the given amount

### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**lightning_invoice_request** | [**LightningInvoiceRequest**](LightningInvoiceRequest.md) |  | [required] |

### Return type

[**models::InvoiceInfo**](InvoiceInfo.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: application/json
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## get_lightning_invoice_by_identifier

> models::LightningReceiveInfo get_lightning_invoice_by_identifier(identifier)


Returns the status of a lightning receive for the provided filter

### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**identifier** | **String** | Payment hash, invoice string or preimage to search for | [required] |

### Return type

[**models::LightningReceiveInfo**](LightningReceiveInfo.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: Not defined
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## lightning_invoices

> Vec<models::LightningReceiveInfo> lightning_invoices()


Returns all the current pending lightning invoices

### Parameters

This endpoint does not need any parameter.

### Return type

[**Vec<models::LightningReceiveInfo>**](LightningReceiveInfo.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: Not defined
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)


## lightning_pay

> models::LightningPayResponse lightning_pay(lightning_pay_request)


Sends a payment to the given lightning destination

### Parameters


Name | Type | Description  | Required | Notes
------------- | ------------- | ------------- | ------------- | -------------
**lightning_pay_request** | [**LightningPayRequest**](LightningPayRequest.md) |  | [required] |

### Return type

[**models::LightningPayResponse**](LightningPayResponse.md)

### Authorization

No authorization required

### HTTP request headers

- **Content-Type**: application/json
- **Accept**: application/json

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

