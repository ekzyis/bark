# Bark.OpenApi.Api.WalletApi

All URIs are relative to *http://localhost*

| Method | HTTP request | Description |
|--------|--------------|-------------|
| [**Address**](WalletApi.md#address) | **PUT** /api/v1/wallet/addresses/next |  |
| [**ArkInfo**](WalletApi.md#arkinfo) | **GET** /api/v1/wallet/ark-info |  |
| [**Balance**](WalletApi.md#balance) | **GET** /api/v1/wallet/balance |  |
| [**Connected**](WalletApi.md#connected) | **GET** /api/v1/wallet/connected |  |
| [**Movements**](WalletApi.md#movements) | **GET** /api/v1/wallet/movements |  |
| [**OffboardAll**](WalletApi.md#offboardall) | **POST** /api/v1/wallet/offboard/all |  |
| [**OffboardVtxos**](WalletApi.md#offboardvtxos) | **POST** /api/v1/wallet/offboard/vtxos |  |
| [**PeakAddress**](WalletApi.md#peakaddress) | **GET** /api/v1/wallet/addresses/peak |  |
| [**PendingRounds**](WalletApi.md#pendingrounds) | **GET** /api/v1/wallet/rounds |  |
| [**RefreshAll**](WalletApi.md#refreshall) | **POST** /api/v1/wallet/refresh/all |  |
| [**RefreshCounterparty**](WalletApi.md#refreshcounterparty) | **POST** /api/v1/wallet/refresh/counterparty |  |
| [**RefreshVtxos**](WalletApi.md#refreshvtxos) | **POST** /api/v1/wallet/refresh/vtxos |  |
| [**Send**](WalletApi.md#send) | **POST** /api/v1/wallet/send |  |
| [**SendOnchain**](WalletApi.md#sendonchain) | **POST** /api/v1/wallet/send-onchain |  |
| [**Sync**](WalletApi.md#sync) | **POST** /api/v1/wallet/sync |  |
| [**Vtxos**](WalletApi.md#vtxos) | **GET** /api/v1/wallet/vtxos |  |

<a id="address"></a>
# **Address**
> Address Address ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class AddressExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);

            try
            {
                Address result = apiInstance.Address();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.Address: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the AddressWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<Address> response = apiInstance.AddressWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.AddressWithHttpInfo: " + e.Message);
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
| **200** | Returns the Ark address |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="arkinfo"></a>
# **ArkInfo**
> ArkInfo ArkInfo ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ArkInfoExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);

            try
            {
                ArkInfo result = apiInstance.ArkInfo();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.ArkInfo: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ArkInfoWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<ArkInfo> response = apiInstance.ArkInfoWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.ArkInfoWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**ArkInfo**](ArkInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the Ark info |  -  |
| **404** | No ark info found |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="balance"></a>
# **Balance**
> Balance Balance ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class BalanceExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);

            try
            {
                Balance result = apiInstance.Balance();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.Balance: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the BalanceWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<Balance> response = apiInstance.BalanceWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.BalanceWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**Balance**](Balance.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the wallet balance |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="connected"></a>
# **Connected**
> ConnectedResponse Connected ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class ConnectedExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);

            try
            {
                ConnectedResponse result = apiInstance.Connected();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.Connected: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the ConnectedWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<ConnectedResponse> response = apiInstance.ConnectedWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.ConnectedWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**ConnectedResponse**](ConnectedResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns whether the wallet is connected to an Ark server |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="movements"></a>
# **Movements**
> List&lt;Movement&gt; Movements ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class MovementsExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);

            try
            {
                List<Movement> result = apiInstance.Movements();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.Movements: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the MovementsWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<List<Movement>> response = apiInstance.MovementsWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.MovementsWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**List&lt;Movement&gt;**](Movement.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the wallet movements |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="offboardall"></a>
# **OffboardAll**
> PendingRoundInfo OffboardAll (OffboardAllRequest offboardAllRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OffboardAllExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var offboardAllRequest = new OffboardAllRequest(); // OffboardAllRequest | 

            try
            {
                PendingRoundInfo result = apiInstance.OffboardAll(offboardAllRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.OffboardAll: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OffboardAllWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<PendingRoundInfo> response = apiInstance.OffboardAllWithHttpInfo(offboardAllRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.OffboardAllWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **offboardAllRequest** | [**OffboardAllRequest**](OffboardAllRequest.md) |  |  |

### Return type

[**PendingRoundInfo**](PendingRoundInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the offboard result |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="offboardvtxos"></a>
# **OffboardVtxos**
> PendingRoundInfo OffboardVtxos (OffboardVtxosRequest offboardVtxosRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class OffboardVtxosExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var offboardVtxosRequest = new OffboardVtxosRequest(); // OffboardVtxosRequest | 

            try
            {
                PendingRoundInfo result = apiInstance.OffboardVtxos(offboardVtxosRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.OffboardVtxos: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the OffboardVtxosWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<PendingRoundInfo> response = apiInstance.OffboardVtxosWithHttpInfo(offboardVtxosRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.OffboardVtxosWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **offboardVtxosRequest** | [**OffboardVtxosRequest**](OffboardVtxosRequest.md) |  |  |

### Return type

[**PendingRoundInfo**](PendingRoundInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the offboard result |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="peakaddress"></a>
# **PeakAddress**
> Address PeakAddress (int index)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class PeakAddressExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var index = 56;  // int | Index for the address.

            try
            {
                Address result = apiInstance.PeakAddress(index);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.PeakAddress: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the PeakAddressWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<Address> response = apiInstance.PeakAddressWithHttpInfo(index);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.PeakAddressWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **index** | **int** | Index for the address. |  |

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
| **200** | Returns the Ark address |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="pendingrounds"></a>
# **PendingRounds**
> List&lt;PendingRoundInfo&gt; PendingRounds ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class PendingRoundsExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);

            try
            {
                List<PendingRoundInfo> result = apiInstance.PendingRounds();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.PendingRounds: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the PendingRoundsWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<List<PendingRoundInfo>> response = apiInstance.PendingRoundsWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.PendingRoundsWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**List&lt;PendingRoundInfo&gt;**](PendingRoundInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the wallet pending rounds |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="refreshall"></a>
# **RefreshAll**
> PendingRoundInfo RefreshAll (RefreshRequest refreshRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class RefreshAllExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var refreshRequest = new RefreshRequest(); // RefreshRequest | 

            try
            {
                PendingRoundInfo result = apiInstance.RefreshAll(refreshRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.RefreshAll: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the RefreshAllWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<PendingRoundInfo> response = apiInstance.RefreshAllWithHttpInfo(refreshRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.RefreshAllWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **refreshRequest** | [**RefreshRequest**](RefreshRequest.md) |  |  |

### Return type

[**PendingRoundInfo**](PendingRoundInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the refresh result |  -  |
| **400** | Bad request - exactly one parameter must be provided |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="refreshcounterparty"></a>
# **RefreshCounterparty**
> PendingRoundInfo RefreshCounterparty (RefreshRequest refreshRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class RefreshCounterpartyExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var refreshRequest = new RefreshRequest(); // RefreshRequest | 

            try
            {
                PendingRoundInfo result = apiInstance.RefreshCounterparty(refreshRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.RefreshCounterparty: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the RefreshCounterpartyWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<PendingRoundInfo> response = apiInstance.RefreshCounterpartyWithHttpInfo(refreshRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.RefreshCounterpartyWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **refreshRequest** | [**RefreshRequest**](RefreshRequest.md) |  |  |

### Return type

[**PendingRoundInfo**](PendingRoundInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the refresh result |  -  |
| **400** | Bad request - exactly one parameter must be provided |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="refreshvtxos"></a>
# **RefreshVtxos**
> PendingRoundInfo RefreshVtxos (RefreshRequest refreshRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class RefreshVtxosExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var refreshRequest = new RefreshRequest(); // RefreshRequest | 

            try
            {
                PendingRoundInfo result = apiInstance.RefreshVtxos(refreshRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.RefreshVtxos: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the RefreshVtxosWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<PendingRoundInfo> response = apiInstance.RefreshVtxosWithHttpInfo(refreshRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.RefreshVtxosWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **refreshRequest** | [**RefreshRequest**](RefreshRequest.md) |  |  |

### Return type

[**PendingRoundInfo**](PendingRoundInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the refresh result |  -  |
| **400** | Bad request - exactly one parameter must be provided |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="send"></a>
# **Send**
> SendResponse Send (SendRequest sendRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class SendExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var sendRequest = new SendRequest(); // SendRequest | 

            try
            {
                SendResponse result = apiInstance.Send(sendRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.Send: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the SendWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<SendResponse> response = apiInstance.SendWithHttpInfo(sendRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.SendWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **sendRequest** | [**SendRequest**](SendRequest.md) |  |  |

### Return type

[**SendResponse**](SendResponse.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Payment sent successfully |  -  |
| **400** | Bad request - invalid parameters |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="sendonchain"></a>
# **SendOnchain**
> PendingRoundInfo SendOnchain (SendOnchainRequest sendOnchainRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class SendOnchainExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var sendOnchainRequest = new SendOnchainRequest(); // SendOnchainRequest | 

            try
            {
                PendingRoundInfo result = apiInstance.SendOnchain(sendOnchainRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.SendOnchain: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the SendOnchainWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<PendingRoundInfo> response = apiInstance.SendOnchainWithHttpInfo(sendOnchainRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.SendOnchainWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **sendOnchainRequest** | [**SendOnchainRequest**](SendOnchainRequest.md) |  |  |

### Return type

[**PendingRoundInfo**](PendingRoundInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the send onchain result |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="sync"></a>
# **Sync**
> void Sync ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class SyncExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);

            try
            {
                apiInstance.Sync();
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.Sync: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the SyncWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    apiInstance.SyncWithHttpInfo();
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.SyncWithHttpInfo: " + e.Message);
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
| **200** | Synced wallet |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="vtxos"></a>
# **Vtxos**
> List&lt;WalletVtxoInfo&gt; Vtxos (bool all = null)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class VtxosExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new WalletApi(config);
            var all = true;  // bool | Return all VTXOs regardless of their state. If not provided, returns only non-spent VTXOs. (optional) 

            try
            {
                List<WalletVtxoInfo> result = apiInstance.Vtxos(all);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling WalletApi.Vtxos: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the VtxosWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<List<WalletVtxoInfo>> response = apiInstance.VtxosWithHttpInfo(all);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling WalletApi.VtxosWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **all** | **bool** | Return all VTXOs regardless of their state. If not provided, returns only non-spent VTXOs. | [optional]  |

### Return type

[**List&lt;WalletVtxoInfo&gt;**](WalletVtxoInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the wallet VTXOs |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

