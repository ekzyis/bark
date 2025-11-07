# LightningApi

All URIs are relative to *http://localhost*

|Method | HTTP request | Description|
|------------- | ------------- | -------------|
|[**lightningInvoice**](#lightninginvoice) | **POST** /api/v1/lightning/receive/invoice | |
|[**lightningInvoices**](#lightninginvoices) | **GET** /api/v1/lightning/receive/invoices | |
|[**lightningPay**](#lightningpay) | **POST** /api/v1/lightning/pay | |
|[**lightningStatus**](#lightningstatus) | **GET** /api/v1/lightning/receive/status | |

# **lightningInvoice**
> InvoiceInfo lightningInvoice(lightningInvoiceRequest)


### Example

```typescript
import {
    LightningApi,
    Configuration,
    LightningInvoiceRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new LightningApi(configuration);

let lightningInvoiceRequest: LightningInvoiceRequest; //

const { status, data } = await apiInstance.lightningInvoice(
    lightningInvoiceRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **lightningInvoiceRequest** | **LightningInvoiceRequest**|  | |


### Return type

**InvoiceInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the created invoice |  -  |
|**400** | Bad request - invalid parameters |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **lightningInvoices**
> Array<LightningReceiveInfo> lightningInvoices()


### Example

```typescript
import {
    LightningApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new LightningApi(configuration);

const { status, data } = await apiInstance.lightningInvoices();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**Array<LightningReceiveInfo>**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns all lightning invoices |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **lightningPay**
> LightningPayResponse lightningPay(lightningPayRequest)


### Example

```typescript
import {
    LightningApi,
    Configuration,
    LightningPayRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new LightningApi(configuration);

let lightningPayRequest: LightningPayRequest; //

const { status, data } = await apiInstance.lightningPay(
    lightningPayRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **lightningPayRequest** | **LightningPayRequest**|  | |


### Return type

**LightningPayResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns payment result |  -  |
|**400** | Bad request - invalid destination or amount |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **lightningStatus**
> LightningStatusResponse lightningStatus(lightningStatusRequest)


### Example

```typescript
import {
    LightningApi,
    Configuration,
    LightningStatusRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new LightningApi(configuration);

let lightningStatusRequest: LightningStatusRequest; //

const { status, data } = await apiInstance.lightningStatus(
    lightningStatusRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **lightningStatusRequest** | **LightningStatusRequest**|  | |


### Return type

**LightningStatusResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the lightning receive status |  -  |
|**400** | Bad request - invalid parameters |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

