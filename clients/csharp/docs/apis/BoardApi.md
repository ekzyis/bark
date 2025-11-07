# Bark.OpenApi.Api.BoardApi

All URIs are relative to *http://localhost*

| Method | HTTP request | Description |
|--------|--------------|-------------|
| [**Board**](BoardApi.md#board) | **POST** /api/v1/board/board |  |
| [**BoardAll**](BoardApi.md#boardall) | **POST** /api/v1/board/board/all |  |
| [**GetPendingBoards**](BoardApi.md#getpendingboards) | **GET** /api/v1/board/board |  |

<a id="board"></a>
# **Board**
> PendingBoardInfo Board (BoardRequest boardRequest)



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class BoardExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new BoardApi(config);
            var boardRequest = new BoardRequest(); // BoardRequest | 

            try
            {
                PendingBoardInfo result = apiInstance.Board(boardRequest);
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling BoardApi.Board: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the BoardWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<PendingBoardInfo> response = apiInstance.BoardWithHttpInfo(boardRequest);
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling BoardApi.BoardWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters

| Name | Type | Description | Notes |
|------|------|-------------|-------|
| **boardRequest** | [**BoardRequest**](BoardRequest.md) |  |  |

### Return type

[**PendingBoardInfo**](PendingBoardInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the board result |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="boardall"></a>
# **BoardAll**
> PendingBoardInfo BoardAll ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class BoardAllExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new BoardApi(config);

            try
            {
                PendingBoardInfo result = apiInstance.BoardAll();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling BoardApi.BoardAll: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the BoardAllWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<PendingBoardInfo> response = apiInstance.BoardAllWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling BoardApi.BoardAllWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**PendingBoardInfo**](PendingBoardInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns the board result |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

<a id="getpendingboards"></a>
# **GetPendingBoards**
> List&lt;PendingBoardInfo&gt; GetPendingBoards ()



### Example
```csharp
using System.Collections.Generic;
using System.Diagnostics;
using Bark.OpenApi.Api;
using Bark.OpenApi.Client;
using Bark.OpenApi.Model;

namespace Example
{
    public class GetPendingBoardsExample
    {
        public static void Main()
        {
            Configuration config = new Configuration();
            config.BasePath = "http://localhost";
            var apiInstance = new BoardApi(config);

            try
            {
                List<PendingBoardInfo> result = apiInstance.GetPendingBoards();
                Debug.WriteLine(result);
            }
            catch (ApiException  e)
            {
                Debug.Print("Exception when calling BoardApi.GetPendingBoards: " + e.Message);
                Debug.Print("Status Code: " + e.ErrorCode);
                Debug.Print(e.StackTrace);
            }
        }
    }
}
```

#### Using the GetPendingBoardsWithHttpInfo variant
This returns an ApiResponse object which contains the response data, status code and headers.

```csharp
try
{
    ApiResponse<List<PendingBoardInfo>> response = apiInstance.GetPendingBoardsWithHttpInfo();
    Debug.Write("Status Code: " + response.StatusCode);
    Debug.Write("Response Headers: " + response.Headers);
    Debug.Write("Response Body: " + response.Data);
}
catch (ApiException e)
{
    Debug.Print("Exception when calling BoardApi.GetPendingBoardsWithHttpInfo: " + e.Message);
    Debug.Print("Status Code: " + e.ErrorCode);
    Debug.Print(e.StackTrace);
}
```

### Parameters
This endpoint does not need any parameter.
### Return type

[**List&lt;PendingBoardInfo&gt;**](PendingBoardInfo.md)

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
| **200** | Returns all pending baords |  -  |
| **500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../../README.md#documentation-for-api-endpoints) [[Back to Model list]](../../README.md#documentation-for-models) [[Back to README]](../../README.md)

