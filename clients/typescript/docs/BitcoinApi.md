# BitcoinApi

All URIs are relative to *http://localhost*

|Method | HTTP request | Description|
|------------- | ------------- | -------------|
|[**tip**](#tip) | **GET** /api/v1/bitcoin/tip | |

# **tip**
> TipResponse tip()


### Example

```typescript
import {
    BitcoinApi,
    Configuration
} from '@second-tech/bark-openapi';

const configuration = new Configuration();
const apiInstance = new BitcoinApi(configuration);

const { status, data } = await apiInstance.tip();
```

### Parameters
This endpoint does not have any parameters.


### Return type

**TipResponse**

### Authorization

No authorization required

### HTTP request headers

 - **Content-Type**: Not defined
 - **Accept**: application/json


### HTTP response details
| Status code | Description | Response headers |
|-------------|-------------|------------------|
|**200** | Returns the current bitcoin tip height |  -  |
|**500** | Internal server error |  -  |

[[Back to top]](#) [[Back to API list]](../README.md#documentation-for-api-endpoints) [[Back to Model list]](../README.md#documentation-for-models) [[Back to README]](../README.md)

