// Offline EIP-1559 contract-creation transaction signing for `evm deploy`.
//
// Reads one JSON request from stdin and writes one JSON result to stdout.
// This helper performs no network I/O and never prints private key material.
//
//   { "action": "account", "privateKey": "0x..." }
//   { "action": "contract-address", "sender": "0x...", "nonce": "0" }
//   { "action": "sign", "privateKey": "0x...", "chainId": "31337",
//     "nonce": "0", "gasLimit": "250000", "maxFeePerGas": "3000000000",
//     "maxPriorityFeePerGas": "1000000000", "value": "0",
//     "data": "0x..." }
//
// `to` is intentionally omitted: this helper builds contract-creation
// transactions only. Values are decimal strings so wei amounts never pass
// through JS floating point.

const fs = require('node:fs');
const {
  createFeeMarket1559Tx,
  createFeeMarket1559TxFromRLP,
} = require('@ethereumjs/tx');
const {
  Mainnet,
  Hardfork,
  createCustomCommon,
} = require('@ethereumjs/common');
const {
  bytesToHex,
  createAddressFromString,
  createContractAddress,
  hexToBytes,
  isValidPrivate,
  privateToAddress,
} = require('@ethereumjs/util');

const HEX_DATA = /^0x(?:[0-9a-fA-F]{2})+$/;

function fail(message) {
  throw new Error(message);
}

function privateKey(request) {
  if (typeof request.privateKey !== 'string') {
    fail('private key must be provided as a hex string');
  }
  const value = request.privateKey.trim();
  if (!/^0x[0-9a-fA-F]{64}$/.test(value)) {
    fail('private key must be a 0x-prefixed 32-byte hex string');
  }
  const bytes = hexToBytes(value);
  if (!isValidPrivate(bytes)) {
    fail('private key is outside the valid secp256k1 range');
  }
  return {
    bytes,
    sender: bytesToHex(privateToAddress(bytes)).toLowerCase(),
  };
}

function bigIntField(request, name, minimum = 0n) {
  const raw = request[name];
  if (typeof raw !== 'string' && typeof raw !== 'number') {
    fail(`${name} is required as a decimal string`);
  }
  let value;
  try {
    value = BigInt(raw);
  } catch {
    fail(`${name} must be an integer`);
  }
  if (value < minimum) {
    fail(`${name} must be >= ${minimum}`);
  }
  return value;
}

function sign(request) {
  const key = privateKey(request);
  const chainId = bigIntField(request, 'chainId', 1n);
  if (chainId > BigInt(Number.MAX_SAFE_INTEGER)) {
    fail('chainId is outside the supported range (1..2^53-1)');
  }
  const nonce = bigIntField(request, 'nonce', 0n);
  const gasLimit = bigIntField(request, 'gasLimit', 1n);
  const maxFeePerGas = bigIntField(request, 'maxFeePerGas', 0n);
  const maxPriorityFeePerGas = bigIntField(request, 'maxPriorityFeePerGas', 0n);
  const value = bigIntField(request, 'value', 0n);
  if (maxPriorityFeePerGas > maxFeePerGas) {
    fail('maxPriorityFeePerGas must not exceed maxFeePerGas');
  }
  if (typeof request.data !== 'string' || !HEX_DATA.test(request.data)) {
    fail('data must be non-empty, even-length 0x-prefixed hex');
  }
  const dataHex = request.data.toLowerCase();
  const data = hexToBytes(dataHex);
  const common = createCustomCommon(
    { chainId: Number(chainId) },
    Mainnet,
    { hardfork: Hardfork.Cancun },
  );
  const unsigned = createFeeMarket1559Tx(
    {
      chainId,
      nonce,
      gasLimit,
      maxFeePerGas,
      maxPriorityFeePerGas,
      value,
      data,
      accessList: [],
    },
    { common },
  );
  const signed = unsigned.sign(key.bytes);
  if (!signed.isSigned() || !signed.verifySignature()) {
    fail('signed transaction failed its own signature verification');
  }
  const sender = signed.getSenderAddress().toString().toLowerCase();
  if (sender !== key.sender) {
    fail('recovered transaction sender does not match the private key');
  }
  const serialized = signed.serialize();
  const transactionHash = bytesToHex(signed.hash()).toLowerCase();
  const rawTransaction = bytesToHex(serialized).toLowerCase();
  const contractAddress = createContractAddress(
    signed.getSenderAddress(),
    nonce,
  )
    .toString()
    .toLowerCase();
  const decoded = createFeeMarket1559TxFromRLP(serialized, { common });
  if (
    !decoded.isSigned() ||
    !decoded.verifySignature() ||
    decoded.chainId !== chainId ||
    decoded.nonce !== nonce ||
    decoded.gasLimit !== gasLimit ||
    decoded.maxFeePerGas !== maxFeePerGas ||
    decoded.maxPriorityFeePerGas !== maxPriorityFeePerGas ||
    decoded.value !== value ||
    bytesToHex(decoded.data).toLowerCase() !== dataHex ||
    bytesToHex(decoded.hash()).toLowerCase() !== transactionHash ||
    decoded.getSenderAddress().toString().toLowerCase() !== sender
  ) {
    fail('re-decoded transaction does not match the signed fields');
  }
  if (!rawTransaction.startsWith('0x02')) {
    fail('serialized transaction is not EIP-1559 typed (0x02)');
  }
  return {
    schema: 'canvas.evm-transaction.v1',
    action: 'sign',
    type: 'eip-1559',
    chainId: chainId.toString(),
    nonce: nonce.toString(),
    gasLimit: gasLimit.toString(),
    maxFeePerGas: maxFeePerGas.toString(),
    maxPriorityFeePerGas: maxPriorityFeePerGas.toString(),
    value: value.toString(),
    sender,
    contractAddress,
    transactionHash,
    rawTransaction,
    data: dataHex,
    dataBytes: data.length,
  };
}

function contractAddress(request) {
  const raw = request.sender;
  if (typeof raw !== 'string' || !/^0x[0-9a-fA-F]{40}$/.test(raw.trim())) {
    fail('sender must be a 0x-prefixed 20-byte hex address');
  }
  const sender = raw.trim().toLowerCase();
  const nonce = bigIntField(request, 'nonce', 0n);
  return {
    schema: 'canvas.evm-tx-address.v1',
    action: 'contract-address',
    sender,
    nonce: nonce.toString(),
    contractAddress: createContractAddress(
      createAddressFromString(sender),
      nonce,
    )
      .toString()
      .toLowerCase(),
  };
}

function main() {
  const request = JSON.parse(fs.readFileSync(0, 'utf8'));
  let result;
  if (request.action === 'account') {
    result = {
      schema: 'canvas.evm-tx-account.v1',
      action: 'account',
      sender: privateKey(request).sender,
    };
  } else if (request.action === 'sign') {
    result = sign(request);
  } else if (request.action === 'contract-address') {
    result = contractAddress(request);
  } else {
    fail('action must be "account", "sign" or "contract-address"');
  }
  process.stdout.write(JSON.stringify(result));
}

try {
  main();
} catch (error) {
  process.stderr.write(String((error && error.message) || error));
  process.exit(1);
}
