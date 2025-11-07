# ExitApi

All URIs are relative to *http://localhost*

|Method | HTTP request | Description|
|------------- | ------------- | -------------|
|[**exitClaimAll**](#exitclaimall) | **POST** /api/v1/exit/claim/all | |
|[**exitClaimVtxos**](#exitclaimvtxos) | **POST** /api/v1/exit/claim/vtxos | |
|[**exitList**](#exitlist) | **GET** /api/v1/exit/list | |
|[**exitProgress**](#exitprogress) | **POST** /api/v1/exit/progress | |
|[**exitStartAll**](#exitstartall) | **POST** /api/v1/exit/start/all | |
|[**exitStartVtxos**](#exitstartvtxos) | **POST** /api/v1/exit/start/vtxos | |
|[**exitStatus**](#exitstatus) | **GET** /api/v1/exit/status | |

# **exitClaimAll**
> ExitClaimResponse exitClaimAll(exitClaimAllRequest)


### Example

```typescript
import {
    ExitApi,
    Configuration,
    ExitClaimAllRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new ExitApi(configuration);

let exitClaimAllRequest: ExitClaimAllRequest; //

const { status, data } = await apiInstance.exitClaimAll(
    exitClaimAllRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **exitClaimAllRequest** | **ExitClaimAllRequest**|  | |


### Return type

**ExitClaimResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Exit claimed successfully |  -  |
|**400** | Bad request - invalid parameters |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **exitClaimVtxos**
> ExitClaimResponse exitClaimVtxos(exitClaimVtxosRequest)


### Example

```typescript
import {
    ExitApi,
    Configuration,
    ExitClaimVtxosRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new ExitApi(configuration);

let exitClaimVtxosRequest: ExitClaimVtxosRequest; //

const { status, data } = await apiInstance.exitClaimVtxos(
    exitClaimVtxosRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **exitClaimVtxosRequest** | **ExitClaimVtxosRequest**|  | |


### Return type

**ExitClaimResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Exit claimed successfully |  -  |
|**400** | Bad request - invalid parameters |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **exitList**
> Array<ExitTransactionStatus> exitList()


### Example

```typescript
import {
    ExitApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new ExitApi(configuration);

let history: boolean; //Whether to include the detailed history of the exit process (optional) (default to undefined)
let transactions: boolean; //Whether to include the exit transactions and their CPFP children (optional) (default to undefined)

const { status, data } = await apiInstance.exitList(
    history,
    transactions
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **history** | [**boolean**] | Whether to include the detailed history of the exit process | (optional) defaults to undefined|
| **transactions** | [**boolean**] | Whether to include the exit transactions and their CPFP children | (optional) defaults to undefined|


### Return type

**Array<ExitTransactionStatus>**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns all exit statuses |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **exitProgress**
> ExitProgressResponse exitProgress(exitProgressRequest)


### Example

```typescript
import {
    ExitApi,
    Configuration,
    ExitProgressRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new ExitApi(configuration);

let exitProgressRequest: ExitProgressRequest; //

const { status, data } = await apiInstance.exitProgress(
    exitProgressRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **exitProgressRequest** | **ExitProgressRequest**|  | |


### Return type

**ExitProgressResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the exit progress |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **exitStartAll**
> ExitStartResponse exitStartAll()


### Example

```typescript
import {
    ExitApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new ExitApi(configuration);

const { status, data } = await apiInstance.exitStartAll();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**ExitStartResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Exit started successfully |  -  |
|**400** | Bad request - no VTXOs specified |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **exitStartVtxos**
> ExitStartResponse exitStartVtxos(exitStartRequest)


### Example

```typescript
import {
    ExitApi,
    Configuration,
    ExitStartRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new ExitApi(configuration);

let exitStartRequest: ExitStartRequest; //

const { status, data } = await apiInstance.exitStartVtxos(
    exitStartRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **exitStartRequest** | **ExitStartRequest**|  | |


### Return type

**ExitStartResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Exit started successfully |  -  |
|**400** | Bad request - no VTXOs specified |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **exitStatus**
> ExitTransactionStatus exitStatus()


### Example

```typescript
import {
    ExitApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new ExitApi(configuration);

let vtxo: string; //The VTXO to check the exit status of (default to undefined)
let history: boolean; //Whether to include the detailed history of the exit process (optional) (default to undefined)
let transactions: boolean; //Whether to include the exit transactions and their CPFP children (optional) (default to undefined)

const { status, data } = await apiInstance.exitStatus(
    vtxo,
    history,
    transactions
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **vtxo** | [**string**] | The VTXO to check the exit status of | defaults to undefined|
| **history** | [**boolean**] | Whether to include the detailed history of the exit process | (optional) defaults to undefined|
| **transactions** | [**boolean**] | Whether to include the exit transactions and their CPFP children | (optional) defaults to undefined|


### Return type

**ExitTransactionStatus**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the exit status |  -  |
|**404** | VTXO not found |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

