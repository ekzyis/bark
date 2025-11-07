# OnchainApi

All URIs are relative to *http://localhost*

|Method | HTTP request | Description|
|------------- | ------------- | -------------|
|[**onchainAddress**](#onchainaddress) | **PUT** /api/v1/onchain/addresses/next | |
|[**onchainBalance**](#onchainbalance) | **GET** /api/v1/onchain/balance | |
|[**onchainDrain**](#onchaindrain) | **POST** /api/v1/onchain/drain | |
|[**onchainSend**](#onchainsend) | **POST** /api/v1/onchain/send | |
|[**onchainSendMany**](#onchainsendmany) | **POST** /api/v1/onchain/send-many | |
|[**onchainSync**](#onchainsync) | **POST** /api/v1/onchain/sync | |
|[**onchainTransactions**](#onchaintransactions) | **GET** /api/v1/onchain/transactions | |
|[**onchainUtxos**](#onchainutxos) | **GET** /api/v1/onchain/utxos | |

# **onchainAddress**
> Address onchainAddress()


### Example

```typescript
import {
    OnchainApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new OnchainApi(configuration);

const { status, data } = await apiInstance.onchainAddress();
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
|**200** | Returns the onchain address |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **onchainBalance**
> OnchainBalance onchainBalance()


### Example

```typescript
import {
    OnchainApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new OnchainApi(configuration);

const { status, data } = await apiInstance.onchainBalance();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**OnchainBalance**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the onchain balance |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **onchainDrain**
> Send onchainDrain(onchainDrainRequest)


### Example

```typescript
import {
    OnchainApi,
    Configuration,
    OnchainDrainRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new OnchainApi(configuration);

let onchainDrainRequest: OnchainDrainRequest; //

const { status, data } = await apiInstance.onchainDrain(
    onchainDrainRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **onchainDrainRequest** | **OnchainDrainRequest**|  | |


### Return type

**Send**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the drain result |  -  |
|**400** | Bad request - invalid destination |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **onchainSend**
> Send onchainSend(onchainSendRequest)


### Example

```typescript
import {
    OnchainApi,
    Configuration,
    OnchainSendRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new OnchainApi(configuration);

let onchainSendRequest: OnchainSendRequest; //

const { status, data } = await apiInstance.onchainSend(
    onchainSendRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **onchainSendRequest** | **OnchainSendRequest**|  | |


### Return type

**Send**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the send result |  -  |
|**400** | Bad request - invalid destination or amount |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **onchainSendMany**
> Send onchainSendMany(onchainSendManyRequest)


### Example

```typescript
import {
    OnchainApi,
    Configuration,
    OnchainSendManyRequest
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new OnchainApi(configuration);

let onchainSendManyRequest: OnchainSendManyRequest; //

const { status, data } = await apiInstance.onchainSendMany(
    onchainSendManyRequest
);
```

### Parameters

|Name | Type | Description  | Notes|
|------------- | ------------- | ------------- | -------------|
| **onchainSendManyRequest** | **OnchainSendManyRequest**|  | |


### Return type

**Send**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: application/json
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the send result |  -  |
|**400** | Bad request - invalid destinations |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **onchainSync**
> onchainSync()


### Example

```typescript
import {
    OnchainApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new OnchainApi(configuration);

const { status, data } = await apiInstance.onchainSync();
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
|**200** | Synced onchain wallet |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **onchainTransactions**
> Array<TransactionInfo> onchainTransactions()


### Example

```typescript
import {
    OnchainApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new OnchainApi(configuration);

const { status, data } = await apiInstance.onchainTransactions();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**Array<TransactionInfo>**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the onchain transactions |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

# **onchainUtxos**
> Array<UtxoInfo> onchainUtxos()


### Example

```typescript
import {
    OnchainApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new OnchainApi(configuration);

const { status, data } = await apiInstance.onchainUtxos();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**Array<UtxoInfo>**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the onchain UTXOs |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

