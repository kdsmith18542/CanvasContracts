// Test-only mock JSON-RPC server for `evm deploy` integration tests.
//
// Usage: node evm_mock_rpc.cjs <config.json>
//
// It listens on an ephemeral 127.0.0.1 port, prints {"url":"http://..."} on
// stdout, and serves enough JSON-RPC methods to exercise the deployment
// client: chain id, nonce, fees, gas estimate, sendRawTransaction (decodes the
// signed EIP-1559 transaction with @ethereumjs/tx and derives its sender,
// hash and contract address), receipt polling, eth_getCode, and head/finalized
// block lookups for confirmation/finality tests. Configuration can force
// failures (send error, reverted receipt, wrong code/hash/address, delayed
// receipts, unsupported finality, canonical block-hash mismatch) and advance
// the simulated head or finalized block per poll. It is a test oracle only and
// never talks to a chain.

const fs = require('node:fs');
const http = require('node:http');
const {
  createFeeMarket1559TxFromRLP,
} = require('@ethereumjs/tx');
const {
  Mainnet,
  Hardfork,
  createCustomCommon,
} = require('@ethereumjs/common');
const {
  bytesToHex,
  createContractAddress,
  hexToBytes,
} = require('@ethereumjs/util');

const configPath = process.argv[2];
if (!configPath) {
  process.stderr.write('usage: node evm_mock_rpc.cjs <config.json>');
  process.exit(1);
}
const cfg = JSON.parse(fs.readFileSync(configPath, 'utf8'));
const defaults = {
  receiptBlockHash: '0x' + 'ab'.repeat(32),
  receiptBlockNumber: 17,
  receiptStatus: '0x1',
  pendingReceiptCalls: 0,
  headBlockIncrement: 0,
  finalizedBlockNumber: null,
  finalizedBlockIncrement: 0,
  finalizedBlockHash: '0x' + 'cd'.repeat(32),
};
for (const [key, value] of Object.entries(defaults)) {
  if (cfg[key] === undefined) cfg[key] = value;
}
if (cfg.headBlockNumber === undefined || cfg.headBlockNumber === null) {
  cfg.headBlockNumber = cfg.receiptBlockNumber;
}
if (cfg.canonicalBlockHash === undefined || cfg.canonicalBlockHash === null) {
  cfg.canonicalBlockHash = cfg.receiptBlockHash;
}

function quantity(value) {
  return '0x' + BigInt(value).toString(16);
}

function configuredHash(value, label) {
  if (typeof value !== 'string' || !/^0x[0-9a-fA-F]{64}$/.test(value)) {
    throw new Error(`config ${label} must be 0x-prefixed 32-byte hex`);
  }
  return value.toLowerCase();
}

function blockHash(value) {
  return configuredHash(value, 'receiptBlockHash');
}

function blockQuantity(value, label) {
  try {
    const parsed = BigInt(value);
    if (parsed < 0n) throw new Error('negative');
    return parsed;
  } catch {
    throw new Error(`config ${label} must be a non-negative integer`);
  }
}

const blockState = {
  head: blockQuantity(cfg.headBlockNumber, 'headBlockNumber'),
  headIncrement: blockQuantity(cfg.headBlockIncrement, 'headBlockIncrement'),
  finalized:
    cfg.finalizedBlockNumber === null
      ? null
      : blockQuantity(cfg.finalizedBlockNumber, 'finalizedBlockNumber'),
  finalizedIncrement: blockQuantity(
    cfg.finalizedBlockIncrement,
    'finalizedBlockIncrement',
  ),
};

function rpcBlock(number, hash) {
  const result = {
    number: quantity(number),
    hash,
    parentHash: '0x' + '00'.repeat(32),
    timestamp: '0x65000000',
    gasLimit: '0x1c9c380',
    gasUsed: '0x0',
    transactions: [],
  };
  if (cfg.baseFeePerGas !== null && cfg.baseFeePerGas !== undefined) {
    result.baseFeePerGas = quantity(cfg.baseFeePerGas);
  }
  return result;
}

function canonicalHash() {
  return configuredHash(cfg.canonicalBlockHash, 'canonicalBlockHash');
}

function getBlockByNumber(params) {
  const tag = String((params && params[0]) !== undefined ? params[0] : '').toLowerCase();
  const receiptBlockNumber = BigInt(cfg.receiptBlockNumber);
  if (tag === 'latest') {
    const head = blockState.head;
    const hash =
      head === receiptBlockNumber
        ? canonicalHash()
        : configuredHash(
            cfg.headBlockHash || '0x' + 'ef'.repeat(32),
            'headBlockHash',
          );
    return rpcBlock(head, hash);
  }
  if (tag === 'finalized') {
    state.finalizedPolls += 1;
    if (blockState.finalized === null) {
      return null;
    }
    const current = blockState.finalized;
    blockState.finalized += blockState.finalizedIncrement;
    const hash = configuredHash(cfg.finalizedBlockHash, 'finalizedBlockHash');
    state.finalizedBlocks[current.toString()] = hash;
    return rpcBlock(current, hash);
  }
  if (/^0x[0-9a-f]+$/.test(tag)) {
    const number = BigInt(tag);
    if (number === receiptBlockNumber) {
      state.receiptBlockLookups += 1;
      return rpcBlock(number, canonicalHash());
    }
    const recordedFinalized = state.finalizedBlocks[number.toString()];
    if (recordedFinalized) {
      return rpcBlock(number, recordedFinalized);
    }
    return rpcBlock(
      number,
      configuredHash(cfg.headBlockHash || '0x' + 'ef'.repeat(32), 'headBlockHash'),
    );
  }
  throw new Error(`unsupported mock block tag ${String(params && params[0])}`);
}

const state = {
  calls: [],
  tx: null,
  sent: null,
  receiptPolls: 0,
  headPolls: 0,
  finalizedPolls: 0,
  receiptBlockLookups: 0,
  finalizedBlocks: {},
  codeCalls: 0,
  codeFor: null,
};

function persist() {
  if (!cfg.captureFile) return;
  fs.writeFileSync(
    cfg.captureFile,
    JSON.stringify(state, null, 2) + '\n',
  );
}

function decodeTransaction(raw) {
  if (typeof raw !== 'string' || !/^0x[0-9a-fA-F]+$/.test(raw)) {
    throw new Error('eth_sendRawTransaction expects 0x-prefixed hex');
  }
  const common = createCustomCommon(
    { chainId: Number(cfg.chainId) },
    Mainnet,
    { hardfork: Hardfork.Cancun },
  );
  const decoded = createFeeMarket1559TxFromRLP(hexToBytes(raw), { common });
  if (!decoded.isSigned() || !decoded.verifySignature()) {
    throw new Error('submitted transaction signature did not verify');
  }
  const sender = decoded.getSenderAddress().toString().toLowerCase();
  return {
    sender,
    chainId: decoded.chainId.toString(),
    nonce: decoded.nonce.toString(),
    gasLimit: decoded.gasLimit.toString(),
    maxFeePerGas: decoded.maxFeePerGas.toString(),
    maxPriorityFeePerGas: decoded.maxPriorityFeePerGas.toString(),
    value: decoded.value.toString(),
    data: bytesToHex(decoded.data).toLowerCase(),
    computedHash: bytesToHex(decoded.hash()).toLowerCase(),
    computedContractAddress: createContractAddress(
      decoded.getSenderAddress(),
      decoded.nonce,
    )
      .toString()
      .toLowerCase(),
    raw: raw.toLowerCase(),
  };
}

function handleRpc(request) {
  const id = request && request.id !== undefined ? request.id : null;
  const method = request && request.method;
  const params = (request && request.params) || [];
  state.calls.push(method);
  try {
    let result;
    switch (method) {
      case 'eth_chainId':
        result = quantity(cfg.chainId);
        break;
      case 'eth_getTransactionCount':
        result = quantity(cfg.nonce);
        break;
      case 'eth_maxPriorityFeePerGas':
        result = quantity(cfg.maxPriorityFeePerGas);
        break;
      case 'eth_blockNumber':
        state.headPolls += 1;
        {
          const current = blockState.head;
          blockState.head += blockState.headIncrement;
          result = quantity(current);
        }
        break;
      case 'eth_getBlockByNumber':
        result = getBlockByNumber(params);
        break;
      case 'eth_estimateGas':
        result = quantity(cfg.gasEstimate);
        break;
      case 'eth_sendRawTransaction': {
        if (cfg.sendError) {
          throw new Error(cfg.sendError);
        }
        const tx = decodeTransaction(params[0]);
        const sentHash = cfg.txHashOverride || tx.computedHash;
        const sentContract =
          cfg.contractAddressOverride || tx.computedContractAddress;
        state.tx = tx;
        state.sent = {
          transactionHash: String(sentHash).toLowerCase(),
          contractAddress: String(sentContract).toLowerCase(),
        };
        result = state.sent.transactionHash;
        break;
      }
      case 'eth_getTransactionReceipt': {
        state.receiptPolls += 1;
        const pending = Number(cfg.pendingReceiptCalls || 0);
        if (!state.tx || !state.sent || state.receiptPolls <= pending) {
          result = null;
          break;
        }
        const reverted = String(cfg.receiptStatus || '0x1') !== '0x1';
        const effectiveGasPrice =
          cfg.effectiveGasPrice === null || cfg.effectiveGasPrice === undefined
            ? BigInt(cfg.baseFeePerGas || 0) + BigInt(cfg.maxPriorityFeePerGas)
            : BigInt(cfg.effectiveGasPrice);
        result = {
          transactionHash: state.sent.transactionHash,
          transactionIndex: '0x0',
          blockHash: blockHash(cfg.receiptBlockHash),
          blockNumber: quantity(cfg.receiptBlockNumber ?? 17),
          from: state.tx.sender,
          to: null,
          cumulativeGasUsed: quantity(cfg.gasUsed),
          gasUsed: quantity(cfg.gasUsed),
          contractAddress: reverted ? null : state.sent.contractAddress,
          logs: [],
          logsBloom: '0x' + '00'.repeat(256),
          status: String(cfg.receiptStatus || '0x1'),
          effectiveGasPrice: quantity(effectiveGasPrice),
        };
        break;
      }
      case 'eth_getCode':
        state.codeCalls += 1;
        state.codeFor = String(params[0] || '').toLowerCase();
        result = cfg.codeOverride || cfg.runtimeCode;
        break;
      default:
        throw new Error(`unsupported mock JSON-RPC method ${String(method)}`);
    }
    persist();
    return { jsonrpc: '2.0', id, result };
  } catch (error) {
    persist();
    return {
      jsonrpc: '2.0',
      id,
      error: { code: -32000, message: String((error && error.message) || error) },
    };
  }
}

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on('data', (chunk) => chunks.push(chunk));
  req.on('end', () => {
    let status = 200;
    let payload;
    try {
      const parsed = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      payload = Array.isArray(parsed)
        ? parsed.map(handleRpc)
        : handleRpc(parsed);
    } catch (error) {
      status = 500;
      payload = {
        jsonrpc: '2.0',
        id: null,
        error: {
          code: -32700,
          message: String((error && error.message) || error),
        },
      };
    }
    const body = JSON.stringify(payload);
    res.writeHead(status, {
      'content-type': 'application/json',
      'content-length': Buffer.byteLength(body),
    });
    res.end(body);
  });
});

server.listen(0, '127.0.0.1', () => {
  const address = server.address();
  process.stdout.write(
    JSON.stringify({
      url: `http://127.0.0.1:${address.port}`,
      port: address.port,
    }) + '\n',
  );
  persist();
});

function shutdown() {
  persist();
  server.close(() => process.exit(0));
  setTimeout(() => process.exit(0), 250).unref();
}
process.on('SIGTERM', shutdown);
process.on('SIGINT', shutdown);
