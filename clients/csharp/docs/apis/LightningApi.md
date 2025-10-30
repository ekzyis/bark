# Bark.OpenApi.Api.LightningApi

All URIs are relative to *http://localhost*

| Method | HTTP request | Description |
|--------|--------------|-------------|
| [**LightningInvoice**](LightningApi.md#lightninginvoice) | **POST** /api/v1/lightning/receive/invoice |  |
| [**LightningInvoices**](LightningApi.md#lightninginvoices) | **GET** /api/v1/lightning/receive/invoices |  |
| [**LightningPay**](LightningApi.md#lightningpay) | **POST** /api/v1/lightning/pay |  |
| [**LightningStatus**](LightningApi.md#lightningstatus) | **GET** /api/v1/lightning/receive/status |  |

<a id="lightninginvoice"></a>
# **LightningInvoice**
> InvoiceInfo LightningInvoice (LightningInvoiceRequest lightningInvoiceRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class LightningInvoiceExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new LightningApi(config);
            var lightningInvoiceRequest = new LightningInvoiceRequest(); // LightningInvoiceRequest | 

            try
            {
                InvoiceInfo result = apiInstance.LightningInvoice(lightningInvoiceRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling LightningApi.LightningInvoice: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the LightningInvoiceWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<InvoiceInfo> response = apiInstance.LightningInvoiceWithHttpInfo(lightningInvoiceRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling LightningApi.LightningInvoiceWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **lightningInvoiceRequest** | [**LightningInvoiceRequest**](LightningInvoiceRequest.md) |  |  |

### Return type

[**InvoiceInfo**](InvoiceInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the created invoice |  -  |
| **400** | Bad request - invalid parameters |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="lightninginvoices"></a>
# **LightningInvoices**
> List&lt;LightningReceiveInfo&gt; LightningInvoices ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class LightningInvoicesExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new LightningApi(config);

            try
            {
                List<LightningReceiveInfo> result = apiInstance.LightningInvoices();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling LightningApi.LightningInvoices: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the LightningInvoicesWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<List<LightningReceiveInfo>> response = apiInstance.LightningInvoicesWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling LightningApi.LightningInvoicesWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**List&lt;LightningReceiveInfo&gt;**](LightningReceiveInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns all lightning invoices |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="lightningpay"></a>
# **LightningPay**
> LightningPayResponse LightningPay (LightningPayRequest lightningPayRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class LightningPayExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new LightningApi(config);
            var lightningPayRequest = new LightningPayRequest(); // LightningPayRequest | 

            try
            {
                LightningPayResponse result = apiInstance.LightningPay(lightningPayRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling LightningApi.LightningPay: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the LightningPayWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<LightningPayResponse> response = apiInstance.LightningPayWithHttpInfo(lightningPayRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling LightningApi.LightningPayWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **lightningPayRequest** | [**LightningPayRequest**](LightningPayRequest.md) |  |  |

### Return type

[**LightningPayResponse**](LightningPayResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns payment result |  -  |
| **400** | Bad request - invalid destination or amount |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="lightningstatus"></a>
# **LightningStatus**
> LightningStatusResponse LightningStatus (LightningStatusRequest lightningStatusRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class LightningStatusExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new LightningApi(config);
            var lightningStatusRequest = new LightningStatusRequest(); // LightningStatusRequest | 

            try
            {
                LightningStatusResponse result = apiInstance.LightningStatus(lightningStatusRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling LightningApi.LightningStatus: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the LightningStatusWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<LightningStatusResponse> response = apiInstance.LightningStatusWithHttpInfo(lightningStatusRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling LightningApi.LightningStatusWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **lightningStatusRequest** | [**LightningStatusRequest**](LightningStatusRequest.md) |  |  |

### Return type

[**LightningStatusResponse**](LightningStatusResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the lightning receive status |  -  |
| **400** | Bad request - invalid parameters |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

