# BoardApi

All URIs are relative to *http://localhost*

|Method | HTTP request | Description|
|------------- | ------------- | -------------|
|[**board**](#board) | **POST** /api/v1/board/board | |
|[**boardAll**](#boardall) | **POST** /api/v1/board/board/all | |
|[**getPendingBoards**](#getpendingboards) | **GET** /api/v1/board/board | |

# **board**
> PendingBoardInfo board(boardRequest)


### Example

```typescript
import {
    BoardApi,
    Configuration,
    BoardRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new BoardApi(configuration);

let boardRequest: BoardRequest; //

const { status, data } = await apiInstance.board(
    boardRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **boardRequest** | **BoardRequest**|  | |


### Return type

**PendingBoardInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the board result |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **boardAll**
> PendingBoardInfo boardAll()


### Example

```typescript
import {
    BoardApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new BoardApi(configuration);

const { status, data } = await apiInstance.boardAll();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**PendingBoardInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the board result |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **getPendingBoards**
> Array<PendingBoardInfo> getPendingBoards()


### Example

```typescript
import {
    BoardApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new BoardApi(configuration);

const { status, data } = await apiInstance.getPendingBoards();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**Array<PendingBoardInfo>**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns all pending baords |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

