# Bark.OpenApi.Api.OnchainApi

All URIs are relative to *http://localhost*

| Method | HTTP request | Description |
|--------|--------------|-------------|
| [**OnchainAddress**](OnchainApi.md#onchainaddress) | **PUT** /api/v1/onchain/addresses/next |  |
| [**OnchainBalance**](OnchainApi.md#onchainbalance) | **GET** /api/v1/onchain/balance |  |
| [**OnchainDrain**](OnchainApi.md#onchaindrain) | **POST** /api/v1/onchain/drain |  |
| [**OnchainSend**](OnchainApi.md#onchainsend) | **POST** /api/v1/onchain/send |  |
| [**OnchainSendMany**](OnchainApi.md#onchainsendmany) | **POST** /api/v1/onchain/send-many |  |
| [**OnchainSync**](OnchainApi.md#onchainsync) | **POST** /api/v1/onchain/sync |  |
| [**OnchainTransactions**](OnchainApi.md#onchaintransactions) | **GET** /api/v1/onchain/transactions |  |
| [**OnchainUtxos**](OnchainApi.md#onchainutxos) | **GET** /api/v1/onchain/utxos |  |

<a id="onchainaddress"></a>
# **OnchainAddress**
> Address OnchainAddress ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OnchainAddressExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new OnchainApi(config);

            try
            {
                Address result = apiInstance.OnchainAddress();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling OnchainApi.OnchainAddress: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OnchainAddressWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<Address> response = apiInstance.OnchainAddressWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling OnchainApi.OnchainAddressWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**Address**](Address.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the onchain address |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="onchainbalance"></a>
# **OnchainBalance**
> OnchainBalance OnchainBalance ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OnchainBalanceExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new OnchainApi(config);

            try
            {
                OnchainBalance result = apiInstance.OnchainBalance();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling OnchainApi.OnchainBalance: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OnchainBalanceWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<OnchainBalance> response = apiInstance.OnchainBalanceWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling OnchainApi.OnchainBalanceWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**OnchainBalance**](OnchainBalance.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the onchain balance |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="onchaindrain"></a>
# **OnchainDrain**
> Send OnchainDrain (OnchainDrainRequest onchainDrainRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OnchainDrainExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new OnchainApi(config);
            var onchainDrainRequest = new OnchainDrainRequest(); // OnchainDrainRequest | 

            try
            {
                Send result = apiInstance.OnchainDrain(onchainDrainRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling OnchainApi.OnchainDrain: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OnchainDrainWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<Send> response = apiInstance.OnchainDrainWithHttpInfo(onchainDrainRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling OnchainApi.OnchainDrainWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **onchainDrainRequest** | [**OnchainDrainRequest**](OnchainDrainRequest.md) |  |  |

### Return type

[**Send**](Send.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the drain result |  -  |
| **400** | Bad request - invalid destination |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="onchainsend"></a>
# **OnchainSend**
> Send OnchainSend (OnchainSendRequest onchainSendRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OnchainSendExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new OnchainApi(config);
            var onchainSendRequest = new OnchainSendRequest(); // OnchainSendRequest | 

            try
            {
                Send result = apiInstance.OnchainSend(onchainSendRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling OnchainApi.OnchainSend: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OnchainSendWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<Send> response = apiInstance.OnchainSendWithHttpInfo(onchainSendRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling OnchainApi.OnchainSendWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **onchainSendRequest** | [**OnchainSendRequest**](OnchainSendRequest.md) |  |  |

### Return type

[**Send**](Send.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the send result |  -  |
| **400** | Bad request - invalid destination or amount |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="onchainsendmany"></a>
# **OnchainSendMany**
> Send OnchainSendMany (OnchainSendManyRequest onchainSendManyRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OnchainSendManyExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new OnchainApi(config);
            var onchainSendManyRequest = new OnchainSendManyRequest(); // OnchainSendManyRequest | 

            try
            {
                Send result = apiInstance.OnchainSendMany(onchainSendManyRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling OnchainApi.OnchainSendMany: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OnchainSendManyWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<Send> response = apiInstance.OnchainSendManyWithHttpInfo(onchainSendManyRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling OnchainApi.OnchainSendManyWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **onchainSendManyRequest** | [**OnchainSendManyRequest**](OnchainSendManyRequest.md) |  |  |

### Return type

[**Send**](Send.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the send result |  -  |
| **400** | Bad request - invalid destinations |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="onchainsync"></a>
# **OnchainSync**
> void OnchainSync ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OnchainSyncExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new OnchainApi(config);

            try
            {
                apiInstance.OnchainSync();
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling OnchainApi.OnchainSync: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OnchainSyncWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    apiInstance.OnchainSyncWithHttpInfo();
}
catch (ApiException e)
{
    Debug.Print("Exception when calling OnchainApi.OnchainSyncWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

void (empty response body)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: Not defined


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Synced onchain wallet |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="onchaintransactions"></a>
# **OnchainTransactions**
> List&lt;TransactionInfo&gt; OnchainTransactions ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OnchainTransactionsExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new OnchainApi(config);

            try
            {
                List<TransactionInfo> result = apiInstance.OnchainTransactions();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling OnchainApi.OnchainTransactions: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OnchainTransactionsWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<List<TransactionInfo>> response = apiInstance.OnchainTransactionsWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling OnchainApi.OnchainTransactionsWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**List&lt;TransactionInfo&gt;**](TransactionInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the onchain transactions |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="onchainutxos"></a>
# **OnchainUtxos**
> List&lt;UtxoInfo&gt; OnchainUtxos ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OnchainUtxosExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new OnchainApi(config);

            try
            {
                List<UtxoInfo> result = apiInstance.OnchainUtxos();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling OnchainApi.OnchainUtxos: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OnchainUtxosWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<List<UtxoInfo>> response = apiInstance.OnchainUtxosWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling OnchainApi.OnchainUtxosWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**List&lt;UtxoInfo&gt;**](UtxoInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the onchain UTXOs |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

