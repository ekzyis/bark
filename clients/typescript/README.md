## @second-tech/bark-openapi@0.1.0-beta.2

This generator creates TypeScript/JavaScript client that utilizes [axios](https://github.com/axios/axios). The generated Node module can be used in the following environments:

Environment
* Node.js
* Webpack
* Browserify

Language level
* ES5 - you must have a Promises/A+ library installed
* ES6

Module system
* CommonJS
* ES6 module system

It can be used in both TypeScript and JavaScript. In TypeScript, the definition will be automatically resolved via `package.json`. ([Reference](https://www.typescriptlang.org/docs/handbook/declaration-files/consumption.html))

### Building

To build and compile the typescript sources to javascript use:
```
npm install
npm run build
```

### Publishing

First build the package then run `npm publish`

### Consuming

navigate to the folder of your consuming project and run one of the following commands.

_published:_

```
npm install @second-tech/bark-openapi@0.1.0-beta.2 --save
```

_unPublished (not recommended):_

```
npm install PATH_TO_GENERATED_PACKAGE --save
```

### Documentation for API Endpoints

All URIs are relative to *http://localhost*

Class | Method | HTTP request | Description
------------ | ------------- | ------------- | -------------
*BitcoinApi* | [**tip**](docs/BitcoinApi.md#tip) | **GET** /api/v1/bitcoin/tip | 
*BoardApi* | [**board**](docs/BoardApi.md#board) | **POST** /api/v1/board/board | 
*BoardApi* | [**boardAll**](docs/BoardApi.md#boardall) | **POST** /api/v1/board/board/all | 
*BoardApi* | [**getPendingBoards**](docs/BoardApi.md#getpendingboards) | **GET** /api/v1/board/board | 
*DefaultApi* | [**ping**](docs/DefaultApi.md#ping) | **GET** /ping | 
*ExitApi* | [**exitClaimAll**](docs/ExitApi.md#exitclaimall) | **POST** /api/v1/exit/claim/all | 
*ExitApi* | [**exitClaimVtxos**](docs/ExitApi.md#exitclaimvtxos) | **POST** /api/v1/exit/claim/vtxos | 
*ExitApi* | [**exitList**](docs/ExitApi.md#exitlist) | **GET** /api/v1/exit/list | 
*ExitApi* | [**exitProgress**](docs/ExitApi.md#exitprogress) | **POST** /api/v1/exit/progress | 
*ExitApi* | [**exitStartAll**](docs/ExitApi.md#exitstartall) | **POST** /api/v1/exit/start/all | 
*ExitApi* | [**exitStartVtxos**](docs/ExitApi.md#exitstartvtxos) | **POST** /api/v1/exit/start/vtxos | 
*ExitApi* | [**exitStatus**](docs/ExitApi.md#exitstatus) | **GET** /api/v1/exit/status | 
*LightningApi* | [**lightningInvoice**](docs/LightningApi.md#lightninginvoice) | **POST** /api/v1/lightning/receive/invoice | 
*LightningApi* | [**lightningInvoices**](docs/LightningApi.md#lightninginvoices) | **GET** /api/v1/lightning/receive/invoices | 
*LightningApi* | [**lightningPay**](docs/LightningApi.md#lightningpay) | **POST** /api/v1/lightning/pay | 
*LightningApi* | [**lightningStatus**](docs/LightningApi.md#lightningstatus) | **GET** /api/v1/lightning/receive/status | 
*OnchainApi* | [**onchainAddress**](docs/OnchainApi.md#onchainaddress) | **PUT** /api/v1/onchain/addresses/next | 
*OnchainApi* | [**onchainBalance**](docs/OnchainApi.md#onchainbalance) | **GET** /api/v1/onchain/balance | 
*OnchainApi* | [**onchainDrain**](docs/OnchainApi.md#onchaindrain) | **POST** /api/v1/onchain/drain | 
*OnchainApi* | [**onchainSend**](docs/OnchainApi.md#onchainsend) | **POST** /api/v1/onchain/send | 
*OnchainApi* | [**onchainSendMany**](docs/OnchainApi.md#onchainsendmany) | **POST** /api/v1/onchain/send-many | 
*OnchainApi* | [**onchainSync**](docs/OnchainApi.md#onchainsync) | **POST** /api/v1/onchain/sync | 
*OnchainApi* | [**onchainTransactions**](docs/OnchainApi.md#onchaintransactions) | **GET** /api/v1/onchain/transactions | 
*OnchainApi* | [**onchainUtxos**](docs/OnchainApi.md#onchainutxos) | **GET** /api/v1/onchain/utxos | 
*WalletApi* | [**address**](docs/WalletApi.md#address) | **PUT** /api/v1/wallet/addresses/next | 
*WalletApi* | [**arkInfo**](docs/WalletApi.md#arkinfo) | **GET** /api/v1/wallet/ark-info | 
*WalletApi* | [**balance**](docs/WalletApi.md#balance) | **GET** /api/v1/wallet/balance | 
*WalletApi* | [**connected**](docs/WalletApi.md#connected) | **GET** /api/v1/wallet/connected | 
*WalletApi* | [**movements**](docs/WalletApi.md#movements) | **GET** /api/v1/wallet/movements | 
*WalletApi* | [**offboardAll**](docs/WalletApi.md#offboardall) | **POST** /api/v1/wallet/offboard/all | 
*WalletApi* | [**offboardVtxos**](docs/WalletApi.md#offboardvtxos) | **POST** /api/v1/wallet/offboard/vtxos | 
*WalletApi* | [**peakAddress**](docs/WalletApi.md#peakaddress) | **GET** /api/v1/wallet/addresses/peak | 
*WalletApi* | [**pendingRounds**](docs/WalletApi.md#pendingrounds) | **GET** /api/v1/wallet/rounds | 
*WalletApi* | [**refreshAll**](docs/WalletApi.md#refreshall) | **POST** /api/v1/wallet/refresh/all | 
*WalletApi* | [**refreshCounterparty**](docs/WalletApi.md#refreshcounterparty) | **POST** /api/v1/wallet/refresh/counterparty | 
*WalletApi* | [**refreshVtxos**](docs/WalletApi.md#refreshvtxos) | **POST** /api/v1/wallet/refresh/vtxos | 
*WalletApi* | [**send**](docs/WalletApi.md#send) | **POST** /api/v1/wallet/send | 
*WalletApi* | [**sendOnchain**](docs/WalletApi.md#sendonchain) | **POST** /api/v1/wallet/send-onchain | 
*WalletApi* | [**sync**](docs/WalletApi.md#sync) | **POST** /api/v1/wallet/sync | 
*WalletApi* | [**vtxos**](docs/WalletApi.md#vtxos) | **GET** /api/v1/wallet/vtxos | 


### Documentation For Models

 - [Address](docs/Address.md)
 - [ArkAddressResponse](docs/ArkAddressResponse.md)
 - [ArkInfo](docs/ArkInfo.md)
 - [Balance](docs/Balance.md)
 - [BoardRequest](docs/BoardRequest.md)
 - [ChildTransactionInfo](docs/ChildTransactionInfo.md)
 - [ConnectedResponse](docs/ConnectedResponse.md)
 - [ExitAwaitingDeltaState](docs/ExitAwaitingDeltaState.md)
 - [ExitClaimAllRequest](docs/ExitClaimAllRequest.md)
 - [ExitClaimInProgressState](docs/ExitClaimInProgressState.md)
 - [ExitClaimResponse](docs/ExitClaimResponse.md)
 - [ExitClaimVtxosRequest](docs/ExitClaimVtxosRequest.md)
 - [ExitClaimableState](docs/ExitClaimableState.md)
 - [ExitClaimedState](docs/ExitClaimedState.md)
 - [ExitError](docs/ExitError.md)
 - [ExitErrorOneOf](docs/ExitErrorOneOf.md)
 - [ExitErrorOneOf1](docs/ExitErrorOneOf1.md)
 - [ExitErrorOneOf10](docs/ExitErrorOneOf10.md)
 - [ExitErrorOneOf11](docs/ExitErrorOneOf11.md)
 - [ExitErrorOneOf12](docs/ExitErrorOneOf12.md)
 - [ExitErrorOneOf13](docs/ExitErrorOneOf13.md)
 - [ExitErrorOneOf14](docs/ExitErrorOneOf14.md)
 - [ExitErrorOneOf15](docs/ExitErrorOneOf15.md)
 - [ExitErrorOneOf16](docs/ExitErrorOneOf16.md)
 - [ExitErrorOneOf17](docs/ExitErrorOneOf17.md)
 - [ExitErrorOneOf18](docs/ExitErrorOneOf18.md)
 - [ExitErrorOneOf19](docs/ExitErrorOneOf19.md)
 - [ExitErrorOneOf2](docs/ExitErrorOneOf2.md)
 - [ExitErrorOneOf20](docs/ExitErrorOneOf20.md)
 - [ExitErrorOneOf21](docs/ExitErrorOneOf21.md)
 - [ExitErrorOneOf22](docs/ExitErrorOneOf22.md)
 - [ExitErrorOneOf23](docs/ExitErrorOneOf23.md)
 - [ExitErrorOneOf3](docs/ExitErrorOneOf3.md)
 - [ExitErrorOneOf4](docs/ExitErrorOneOf4.md)
 - [ExitErrorOneOf5](docs/ExitErrorOneOf5.md)
 - [ExitErrorOneOf6](docs/ExitErrorOneOf6.md)
 - [ExitErrorOneOf7](docs/ExitErrorOneOf7.md)
 - [ExitErrorOneOf8](docs/ExitErrorOneOf8.md)
 - [ExitErrorOneOf9](docs/ExitErrorOneOf9.md)
 - [ExitListRequest](docs/ExitListRequest.md)
 - [ExitProcessingState](docs/ExitProcessingState.md)
 - [ExitProgressRequest](docs/ExitProgressRequest.md)
 - [ExitProgressResponse](docs/ExitProgressResponse.md)
 - [ExitProgressStatus](docs/ExitProgressStatus.md)
 - [ExitStartRequest](docs/ExitStartRequest.md)
 - [ExitStartResponse](docs/ExitStartResponse.md)
 - [ExitStartState](docs/ExitStartState.md)
 - [ExitState](docs/ExitState.md)
 - [ExitStateOneOf](docs/ExitStateOneOf.md)
 - [ExitStateOneOf1](docs/ExitStateOneOf1.md)
 - [ExitStateOneOf2](docs/ExitStateOneOf2.md)
 - [ExitStateOneOf3](docs/ExitStateOneOf3.md)
 - [ExitStateOneOf4](docs/ExitStateOneOf4.md)
 - [ExitStateOneOf5](docs/ExitStateOneOf5.md)
 - [ExitStatusRequest](docs/ExitStatusRequest.md)
 - [ExitTransactionPackage](docs/ExitTransactionPackage.md)
 - [ExitTransactionStatus](docs/ExitTransactionStatus.md)
 - [ExitTx](docs/ExitTx.md)
 - [ExitTxOrigin](docs/ExitTxOrigin.md)
 - [ExitTxOriginOneOf](docs/ExitTxOriginOneOf.md)
 - [ExitTxOriginOneOf1](docs/ExitTxOriginOneOf1.md)
 - [ExitTxOriginOneOf2](docs/ExitTxOriginOneOf2.md)
 - [ExitTxStatus](docs/ExitTxStatus.md)
 - [ExitTxStatusOneOf](docs/ExitTxStatusOneOf.md)
 - [ExitTxStatusOneOf1](docs/ExitTxStatusOneOf1.md)
 - [ExitTxStatusOneOf2](docs/ExitTxStatusOneOf2.md)
 - [ExitTxStatusOneOf3](docs/ExitTxStatusOneOf3.md)
 - [ExitTxStatusOneOf4](docs/ExitTxStatusOneOf4.md)
 - [ExitTxStatusOneOf5](docs/ExitTxStatusOneOf5.md)
 - [ExitTxStatusOneOf6](docs/ExitTxStatusOneOf6.md)
 - [InvoiceInfo](docs/InvoiceInfo.md)
 - [LightningInvoiceRequest](docs/LightningInvoiceRequest.md)
 - [LightningPayRequest](docs/LightningPayRequest.md)
 - [LightningPayResponse](docs/LightningPayResponse.md)
 - [LightningReceiveBalance](docs/LightningReceiveBalance.md)
 - [LightningReceiveInfo](docs/LightningReceiveInfo.md)
 - [LightningStatusRequest](docs/LightningStatusRequest.md)
 - [LightningStatusResponse](docs/LightningStatusResponse.md)
 - [Movement](docs/Movement.md)
 - [OffboardAllRequest](docs/OffboardAllRequest.md)
 - [OffboardVtxosRequest](docs/OffboardVtxosRequest.md)
 - [OnchainBalance](docs/OnchainBalance.md)
 - [OnchainDrainRequest](docs/OnchainDrainRequest.md)
 - [OnchainSendManyRequest](docs/OnchainSendManyRequest.md)
 - [OnchainSendRequest](docs/OnchainSendRequest.md)
 - [PeakAddressRequest](docs/PeakAddressRequest.md)
 - [PendingBoardInfo](docs/PendingBoardInfo.md)
 - [PendingRoundInfo](docs/PendingRoundInfo.md)
 - [RecipientInfo](docs/RecipientInfo.md)
 - [RefreshRequest](docs/RefreshRequest.md)
 - [RoundStatus](docs/RoundStatus.md)
 - [RoundStatusOneOf](docs/RoundStatusOneOf.md)
 - [RoundStatusOneOf1](docs/RoundStatusOneOf1.md)
 - [RoundStatusOneOf2](docs/RoundStatusOneOf2.md)
 - [RoundStatusOneOf3](docs/RoundStatusOneOf3.md)
 - [Send](docs/Send.md)
 - [SendOnchainRequest](docs/SendOnchainRequest.md)
 - [SendRequest](docs/SendRequest.md)
 - [SendResponse](docs/SendResponse.md)
 - [TipResponse](docs/TipResponse.md)
 - [TransactionInfo](docs/TransactionInfo.md)
 - [UtxoInfo](docs/UtxoInfo.md)
 - [VtxoInfo](docs/VtxoInfo.md)
 - [VtxosQuery](docs/VtxosQuery.md)
 - [WalletVtxoInfo](docs/WalletVtxoInfo.md)


<a id="documentation-for-authorization"></a>
## Documentation For Authorization

Endpoints do not require authorization.

