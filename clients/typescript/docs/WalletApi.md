# WalletApi

All URIs are relative to *http://localhost*

|Method | HTTP request | Description|
|------------- | ------------- | -------------|
|[**address**](#address) | **PUT** /api/v1/wallet/addresses/next | |
|[**arkInfo**](#arkinfo) | **GET** /api/v1/wallet/ark-info | |
|[**balance**](#balance) | **GET** /api/v1/wallet/balance | |
|[**connected**](#connected) | **GET** /api/v1/wallet/connected | |
|[**movements**](#movements) | **GET** /api/v1/wallet/movements | |
|[**offboardAll**](#offboardall) | **POST** /api/v1/wallet/offboard/all | |
|[**offboardVtxos**](#offboardvtxos) | **POST** /api/v1/wallet/offboard/vtxos | |
|[**peakAddress**](#peakaddress) | **GET** /api/v1/wallet/addresses/peak | |
|[**pendingRounds**](#pendingrounds) | **GET** /api/v1/wallet/rounds | |
|[**refreshAll**](#refreshall) | **POST** /api/v1/wallet/refresh/all | |
|[**refreshCounterparty**](#refreshcounterparty) | **POST** /api/v1/wallet/refresh/counterparty | |
|[**refreshVtxos**](#refreshvtxos) | **POST** /api/v1/wallet/refresh/vtxos | |
|[**send**](#send) | **POST** /api/v1/wallet/send | |
|[**sendOnchain**](#sendonchain) | **POST** /api/v1/wallet/send-onchain | |
|[**sync**](#sync) | **POST** /api/v1/wallet/sync | |
|[**vtxos**](#vtxos) | **GET** /api/v1/wallet/vtxos | |

# **address**
> Address address()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

const { status, data } = await apiInstance.address();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**Address**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the Ark address |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **arkInfo**
> ArkInfo arkInfo()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

const { status, data } = await apiInstance.arkInfo();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**ArkInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the Ark info |  -  |
|**404** | No ark info found |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **balance**
> Balance balance()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

const { status, data } = await apiInstance.balance();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**Balance**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the wallet balance |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **connected**
> ConnectedResponse connected()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

const { status, data } = await apiInstance.connected();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**ConnectedResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns whether the wallet is connected to an Ark server |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **movements**
> Array<Movement> movements()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

const { status, data } = await apiInstance.movements();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**Array<Movement>**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the wallet movements |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **offboardAll**
> PendingRoundInfo offboardAll(offboardAllRequest)


### Example

```typescript
import {
    WalletApi,
    Configuration,
    OffboardAllRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let offboardAllRequest: OffboardAllRequest; //

const { status, data } = await apiInstance.offboardAll(
    offboardAllRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **offboardAllRequest** | **OffboardAllRequest**|  | |


### Return type

**PendingRoundInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the offboard result |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **offboardVtxos**
> PendingRoundInfo offboardVtxos(offboardVtxosRequest)


### Example

```typescript
import {
    WalletApi,
    Configuration,
    OffboardVtxosRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let offboardVtxosRequest: OffboardVtxosRequest; //

const { status, data } = await apiInstance.offboardVtxos(
    offboardVtxosRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **offboardVtxosRequest** | **OffboardVtxosRequest**|  | |


### Return type

**PendingRoundInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the offboard result |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **peakAddress**
> Address peakAddress()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let index: number; //Index for the address. (default to undefined)

const { status, data } = await apiInstance.peakAddress(
    index
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **index** | [**number**] | Index for the address. | defaults to undefined|


### Return type

**Address**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the Ark address |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **pendingRounds**
> Array<PendingRoundInfo> pendingRounds()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

const { status, data } = await apiInstance.pendingRounds();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**Array<PendingRoundInfo>**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the wallet pending rounds |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **refreshAll**
> PendingRoundInfo refreshAll(refreshRequest)


### Example

```typescript
import {
    WalletApi,
    Configuration,
    RefreshRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let refreshRequest: RefreshRequest; //

const { status, data } = await apiInstance.refreshAll(
    refreshRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **refreshRequest** | **RefreshRequest**|  | |


### Return type

**PendingRoundInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the refresh result |  -  |
|**400** | Bad request - exactly one parameter must be provided |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **refreshCounterparty**
> PendingRoundInfo refreshCounterparty(refreshRequest)


### Example

```typescript
import {
    WalletApi,
    Configuration,
    RefreshRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let refreshRequest: RefreshRequest; //

const { status, data } = await apiInstance.refreshCounterparty(
    refreshRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **refreshRequest** | **RefreshRequest**|  | |


### Return type

**PendingRoundInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the refresh result |  -  |
|**400** | Bad request - exactly one parameter must be provided |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **refreshVtxos**
> PendingRoundInfo refreshVtxos(refreshRequest)


### Example

```typescript
import {
    WalletApi,
    Configuration,
    RefreshRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let refreshRequest: RefreshRequest; //

const { status, data } = await apiInstance.refreshVtxos(
    refreshRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **refreshRequest** | **RefreshRequest**|  | |


### Return type

**PendingRoundInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the refresh result |  -  |
|**400** | Bad request - exactly one parameter must be provided |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **send**
> SendResponse send(sendRequest)


### Example

```typescript
import {
    WalletApi,
    Configuration,
    SendRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let sendRequest: SendRequest; //

const { status, data } = await apiInstance.send(
    sendRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **sendRequest** | **SendRequest**|  | |


### Return type

**SendResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Payment sent successfully |  -  |
|**400** | Bad request - invalid parameters |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **sendOnchain**
> PendingRoundInfo sendOnchain(sendOnchainRequest)


### Example

```typescript
import {
    WalletApi,
    Configuration,
    SendOnchainRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let sendOnchainRequest: SendOnchainRequest; //

const { status, data } = await apiInstance.sendOnchain(
    sendOnchainRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **sendOnchainRequest** | **SendOnchainRequest**|  | |


### Return type

**PendingRoundInfo**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the send onchain result |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **sync**
> sync()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

const { status, data } = await apiInstance.sync();
```

### Parameters
This endpoint does not have any parameters.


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
|**200** | Synced wallet |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **vtxos**
> Array<WalletVtxoInfo> vtxos()


### Example

```typescript
import {
    WalletApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new WalletApi(configuration);

let all: boolean; //Return all VTXOs regardless of their state. If not provided, returns only non-spent VTXOs. (optional) (default to undefined)

const { status, data } = await apiInstance.vtxos(
    all
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **all** | [**boolean**] | Return all VTXOs regardless of their state. If not provided, returns only non-spent VTXOs. | (optional) defaults to undefined|


### Return type

**Array<WalletVtxoInfo>**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the wallet VTXOs |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

