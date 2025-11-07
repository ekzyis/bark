# Bark.OpenApi.Api.ExitApi

All URIs are relative to *http://localhost*

| Method | HTTP request | Description |
|--------|--------------|-------------|
| [**ExitClaimAll**](ExitApi.md#exitclaimall) | **POST** /api/v1/exit/claim/all |  |
| [**ExitClaimVtxos**](ExitApi.md#exitclaimvtxos) | **POST** /api/v1/exit/claim/vtxos |  |
| [**ExitList**](ExitApi.md#exitlist) | **GET** /api/v1/exit/list |  |
| [**ExitProgress**](ExitApi.md#exitprogress) | **POST** /api/v1/exit/progress |  |
| [**ExitStartAll**](ExitApi.md#exitstartall) | **POST** /api/v1/exit/start/all |  |
| [**ExitStartVtxos**](ExitApi.md#exitstartvtxos) | **POST** /api/v1/exit/start/vtxos |  |
| [**ExitStatus**](ExitApi.md#exitstatus) | **GET** /api/v1/exit/status |  |

<a id="exitclaimall"></a>
# **ExitClaimAll**
> ExitClaimResponse ExitClaimAll (ExitClaimAllRequest exitClaimAllRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ExitClaimAllExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new ExitApi(config);
            var exitClaimAllRequest = new ExitClaimAllRequest(); // ExitClaimAllRequest | 

            try
            {
                ExitClaimResponse result = apiInstance.ExitClaimAll(exitClaimAllRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling ExitApi.ExitClaimAll: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ExitClaimAllWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<ExitClaimResponse> response = apiInstance.ExitClaimAllWithHttpInfo(exitClaimAllRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling ExitApi.ExitClaimAllWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **exitClaimAllRequest** | [**ExitClaimAllRequest**](ExitClaimAllRequest.md) |  |  |

### Return type

[**ExitClaimResponse**](ExitClaimResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Exit claimed successfully |  -  |
| **400** | Bad request - invalid parameters |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="exitclaimvtxos"></a>
# **ExitClaimVtxos**
> ExitClaimResponse ExitClaimVtxos (ExitClaimVtxosRequest exitClaimVtxosRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ExitClaimVtxosExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new ExitApi(config);
            var exitClaimVtxosRequest = new ExitClaimVtxosRequest(); // ExitClaimVtxosRequest | 

            try
            {
                ExitClaimResponse result = apiInstance.ExitClaimVtxos(exitClaimVtxosRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling ExitApi.ExitClaimVtxos: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ExitClaimVtxosWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<ExitClaimResponse> response = apiInstance.ExitClaimVtxosWithHttpInfo(exitClaimVtxosRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling ExitApi.ExitClaimVtxosWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **exitClaimVtxosRequest** | [**ExitClaimVtxosRequest**](ExitClaimVtxosRequest.md) |  |  |

### Return type

[**ExitClaimResponse**](ExitClaimResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Exit claimed successfully |  -  |
| **400** | Bad request - invalid parameters |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="exitlist"></a>
# **ExitList**
> List&lt;ExitTransactionStatus&gt; ExitList (bool history = null, bool transactions = null)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ExitListExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new ExitApi(config);
            var history = true;  // bool | Whether to include the detailed history of the exit process (optional) 
            var transactions = true;  // bool | Whether to include the exit transactions and their CPFP children (optional) 

            try
            {
                List<ExitTransactionStatus> result = apiInstance.ExitList(history, transactions);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling ExitApi.ExitList: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ExitListWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<List<ExitTransactionStatus>> response = apiInstance.ExitListWithHttpInfo(history, transactions);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling ExitApi.ExitListWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **history** | **bool** | Whether to include the detailed history of the exit process | [optional]  |
| **transactions** | **bool** | Whether to include the exit transactions and their CPFP children | [optional]  |

### Return type

[**List&lt;ExitTransactionStatus&gt;**](ExitTransactionStatus.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns all exit statuses |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="exitprogress"></a>
# **ExitProgress**
> ExitProgressResponse ExitProgress (ExitProgressRequest exitProgressRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ExitProgressExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new ExitApi(config);
            var exitProgressRequest = new ExitProgressRequest(); // ExitProgressRequest | 

            try
            {
                ExitProgressResponse result = apiInstance.ExitProgress(exitProgressRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling ExitApi.ExitProgress: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ExitProgressWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<ExitProgressResponse> response = apiInstance.ExitProgressWithHttpInfo(exitProgressRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling ExitApi.ExitProgressWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **exitProgressRequest** | [**ExitProgressRequest**](ExitProgressRequest.md) |  |  |

### Return type

[**ExitProgressResponse**](ExitProgressResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the exit progress |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="exitstartall"></a>
# **ExitStartAll**
> ExitStartResponse ExitStartAll ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ExitStartAllExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new ExitApi(config);

            try
            {
                ExitStartResponse result = apiInstance.ExitStartAll();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling ExitApi.ExitStartAll: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ExitStartAllWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<ExitStartResponse> response = apiInstance.ExitStartAllWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling ExitApi.ExitStartAllWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**ExitStartResponse**](ExitStartResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Exit started successfully |  -  |
| **400** | Bad request - no VTXOs specified |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="exitstartvtxos"></a>
# **ExitStartVtxos**
> ExitStartResponse ExitStartVtxos (ExitStartRequest exitStartRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ExitStartVtxosExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new ExitApi(config);
            var exitStartRequest = new ExitStartRequest(); // ExitStartRequest | 

            try
            {
                ExitStartResponse result = apiInstance.ExitStartVtxos(exitStartRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling ExitApi.ExitStartVtxos: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ExitStartVtxosWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<ExitStartResponse> response = apiInstance.ExitStartVtxosWithHttpInfo(exitStartRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling ExitApi.ExitStartVtxosWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **exitStartRequest** | [**ExitStartRequest**](ExitStartRequest.md) |  |  |

### Return type

[**ExitStartResponse**](ExitStartResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Exit started successfully |  -  |
| **400** | Bad request - no VTXOs specified |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="exitstatus"></a>
# **ExitStatus**
> ExitTransactionStatus ExitStatus (string vtxo, bool history = null, bool transactions = null)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ExitStatusExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new ExitApi(config);
            var vtxo = "vtxo_example";  // string | The VTXO to check the exit status of
            var history = true;  // bool | Whether to include the detailed history of the exit process (optional) 
            var transactions = true;  // bool | Whether to include the exit transactions and their CPFP children (optional) 

            try
            {
                ExitTransactionStatus result = apiInstance.ExitStatus(vtxo, history, transactions);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling ExitApi.ExitStatus: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ExitStatusWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<ExitTransactionStatus> response = apiInstance.ExitStatusWithHttpInfo(vtxo, history, transactions);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling ExitApi.ExitStatusWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **vtxo** | **string** | The VTXO to check the exit status of |  |
| **history** | **bool** | Whether to include the detailed history of the exit process | [optional]  |
| **transactions** | **bool** | Whether to include the exit transactions and their CPFP children | [optional]  |

### Return type

[**ExitTransactionStatus**](ExitTransactionStatus.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the exit status |  -  |
| **404** | VTXO not found |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

