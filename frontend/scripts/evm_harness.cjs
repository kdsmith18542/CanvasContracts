// Test harness: compile a generated Solidity contract with pinned solc, deploy
// it on the ethereumjs EVM, execute ABI calls and report logs/revert reasons
// and selected storage slots as JSON. Stdin: one JSON request; stdout: one JSON
// response. This is a test oracle only, not a production EVM node.
'use strict';

const fs = require('fs');
const path = require('path');
const solc = require('solc');
const { createEVM } = require('@ethereumjs/evm');
const { Common, Hardfork, Mainnet } = require('@ethereumjs/common');
const { createBlock } = require('@ethereumjs/block');
const {
  bytesToHex,
  hexToBytes,
  utf8ToBytes,
  concatBytes,
  createAccount,
  createAddressFromString,
} = require('@ethereumjs/util');
const { keccak_256: keccak256 } = require('@noble/hashes/sha3.js');

const GAS = 10_000_000n;

function hex(value) {
  return bytesToHex(value);
}

function word(n) {
  return BigInt.asUintN(256, BigInt(n)).toString(16).padStart(64, '0');
}

function selector(signature) {
  return hex(keccak256(utf8ToBytes(signature)).slice(0, 4));
}

function eventTopic(signature) {
  return hex(keccak256(utf8ToBytes(signature)));
}

function uintToBytes(n, bits) {
  const value = BigInt(n);
  const limit = 1n << BigInt(bits);
  if (value < 0n || value >= limit) throw new Error(`value out of range for uint${bits}: ${n}`);
  return value.toString(16).padStart(bits / 4, '0');
}

function intToBytes(n, bits) {
  const value = BigInt(n);
  const limit = 1n << BigInt(bits - 1);
  if (value < -limit || value >= limit) throw new Error(`value out of range for int${bits}: ${n}`);
  const encoded = BigInt.asUintN(bits, value);
  return encoded.toString(16).padStart(bits / 4, '0');
}

function encodeStatic(type, value) {
  if (/^uint\d+$/.test(type)) return uintToBytes(value, Number(type.slice(4))).padStart(64, '0');
  if (/^int\d+$/.test(type)) {
    // Validate the range at the narrow ABI width, then sign-extend the ABI head
    // word to 256 bits (unlike uint, negative int128 values need 0xff high bits).
    const bits = Number(type.slice(3));
    intToBytes(value, bits);
    return BigInt.asUintN(256, BigInt(value)).toString(16).padStart(64, '0');
  }
  if (type === 'bool') return (value === true || value === 'true' ? 1 : 0).toString(16).padStart(64, '0');
  if (type === 'address') {
    const address = value.toLowerCase().replace(/^0x/, '');
    if (!/^[0-9a-f]{40}$/.test(address)) throw new Error(`bad address: ${value}`);
    return address.padStart(64, '0');
  }
  if (type === 'bytes32') {
    const raw = String(value).replace(/^0x/, '').toLowerCase();
    if (!/^[0-9a-f]{64}$/.test(raw)) throw new Error(`bad bytes32: ${value}`);
    return raw;
  }
  throw new Error(`unsupported static ABI type: ${type}`);
}

function encodeArg(type, value) {
  if (type === 'string') {
    const bytes = Buffer.from(String(value), 'utf8');
    const padded = Buffer.alloc(Math.ceil(bytes.length / 32) * 32);
    bytes.copy(padded);
    return { head: null, tail: word(bytes.length) + padded.toString('hex') };
  }
  if (type === 'bytes') {
    const bytes = Buffer.from(String(value).replace(/^0x/, ''), 'hex');
    const padded = Buffer.alloc(Math.ceil(bytes.length / 32) * 32);
    bytes.copy(padded);
    return { head: null, tail: word(bytes.length) + padded.toString('hex') };
  }
  return { head: encodeStatic(type, value), tail: '' };
}

function encodeArgs(types, values) {
  if (types.length !== values.length) throw new Error(`arity mismatch: ${types.length} vs ${values.length}`);
  const headLength = 32 * types.length;
  let tail = '';
  const heads = [];
  for (let i = 0; i < types.length; i++) {
    const encoded = encodeArg(types[i], values[i]);
    if (encoded.head !== null) {
      heads.push(encoded.head);
    } else {
      heads.push(word(headLength + tail.length / 2));
      tail += encoded.tail;
    }
  }
  return heads.join('') + tail;
}

function decodeWord(type, wordHex) {
  if (type === 'bool') return BigInt('0x' + wordHex) === 1n;
  if (type === 'address') return '0x' + wordHex.slice(-40);
  if (/^uint\d+$/.test(type)) return BigInt('0x' + wordHex).toString();
  if (/^int\d+$/.test(type)) return BigInt.asIntN(Number(type.slice(3)), BigInt('0x' + wordHex)).toString();
  if (type === 'bytes32') return '0x' + wordHex;
  throw new Error(`unsupported static ABI type: ${type}`);
}

function decodeArgs(types, dataHex) {
  const data = dataHex.replace(/^0x/, '');
  const values = [];
  for (let i = 0; i < types.length; i++) {
    const type = types[i];
    if (type === 'string' || type === 'bytes') {
      const offset = Number(BigInt('0x' + data.slice(i * 64, i * 64 + 64)));
      const length = Number(BigInt('0x' + data.slice(offset * 2, offset * 2 + 64)));
      const body = data.slice(offset * 2 + 64, offset * 2 + 64 + length * 2);
      values.push(type === 'string' ? Buffer.from(body, 'hex').toString('utf8') : '0x' + body);
    } else {
      const wordHex = data.slice(i * 64, i * 64 + 64);
      values.push(decodeWord(type, wordHex));
    }
  }
  return values;
}

function canonicalType(type) {
  return typeof type === 'string' ? type : type.type;
}

function compile(source) {
  const frontendRoot = path.resolve(__dirname, '..');
  const sources = { 'Contract.sol': { content: source } };
  const seen = new Set(['Contract.sol']);
  const importPattern = /import\s+(?:[^;]*?\s+from\s+)?["']([^"']+)["']\s*;/g;
  const collectImports = (unit, content) => {
    for (const match of content.matchAll(importPattern)) {
      const specifier = match[1];
      let childUnit;
      if (specifier.startsWith('.')) {
        childUnit = path.posix.normalize(path.posix.join(path.posix.dirname(unit), specifier));
      } else if (specifier.startsWith('@openzeppelin/')) {
        childUnit = specifier;
      } else {
        throw new Error(`unsupported Solidity import in EVM harness: ${specifier}`);
      }
      if (seen.has(childUnit)) continue;
      seen.add(childUnit);
      const filePath = path.join(frontendRoot, 'node_modules', ...childUnit.split('/'));
      const childContent = fs.readFileSync(filePath, 'utf8');
      sources[childUnit] = { content: childContent };
      collectImports(childUnit, childContent);
    }
  };
  collectImports('Contract.sol', source);
  const input = {
    language: 'Solidity',
    sources,
    settings: {
      evmVersion: 'cancun',
      optimizer: { enabled: false },
      outputSelection: { '*': { '*': ['abi', 'evm.bytecode.object'] } },
    },
  };
  let output;
  try {
    output = JSON.parse(solc.compile(JSON.stringify(input)));
  } catch (error) {
    throw new Error(`solc failed: ${String(error)}`);
  }
  const errors = (output.errors || []).filter((error) => error.severity === 'error');
  if (errors.length > 0) {
    throw new Error(errors.map((error) => error.formattedMessage || error.message).join('\n'));
  }
  const [name, compiled] = Object.entries(output.contracts['Contract.sol'])[0];
  return { name, abi: compiled.abi, bytecode: '0x' + compiled.evm.bytecode.object };
}

function decodeRevert(reason) {
  if (!reason || !reason.startsWith('0x08c379a0')) return null;
  try {
    return decodeArgs(['string'], '0x' + reason.slice(10))[0];
  } catch {
    return null;
  }
}

function logEvents(abi, logs) {
  const byTopic = new Map();
  for (const entry of abi) {
    if (entry.type !== 'event') continue;
    const types = entry.inputs.map((input) => input.type);
    const topic = eventTopic(`${entry.name}(${types.join(',')})`);
    byTopic.set(topic, { name: entry.name, inputs: entry.inputs });
  }
  return (logs || []).map(([address, topics, data]) => {
    const topic0 = hex(topics[0]);
    const known = byTopic.get(topic0);
    if (!known) {
      return { name: null, topic: topic0, address: hex(address), data: hex(data) };
    }
    const values = new Array(known.inputs.length);
    const dataTypes = [];
    const dataPositions = [];
    let topicIndex = 1;
    for (let i = 0; i < known.inputs.length; i++) {
      const input = known.inputs[i];
      if (input.indexed) {
        const topic = hex(topics[topicIndex++]).replace(/^0x/, '');
        if (input.type === 'bytes32') values[i] = '0x' + topic;
        else if (input.type === 'address') values[i] = '0x' + topic.slice(-40);
        else values[i] = decodeWord(input.type, topic);
      } else {
        dataTypes.push(input.type);
        dataPositions.push(i);
      }
    }
    const decoded = dataTypes.length ? decodeArgs(dataTypes, hex(data)) : [];
    for (let j = 0; j < dataPositions.length; j++) values[dataPositions[j]] = decoded[j];
    return {
      name: known.name,
      values,
    };
  });
}

function toBytes(value) {
  if (typeof value !== 'string') return hexToBytes('0x' + value);
  return hexToBytes(value.startsWith('0x') ? value : '0x' + value);
}

async function runCall(evm, caller, to, data, value = 0n, block = undefined) {
  const result = await evm.runCall({
    caller,
    to,
    value,
    data,
    gasLimit: GAS,
    ...(block ? { block } : {}),
  });
  const execResult = result.execResult;
  const failed = execResult.exceptionError !== undefined;
  const output = {
    ok: !failed,
    error: failed ? execResult.exceptionError.error : null,
    revertReason: failed ? decodeRevert(hex(execResult.returnValue)) : null,
    returnValue: hex(execResult.returnValue),
    gasUsed: execResult.executionGasUsed.toString(),
    logs: logEvents(evm._abi || [], execResult.logs || []),
  };
  return { result, output };
}

function decodeStorageValue(valueType, hexValue) {
  const padded = hexValue.replace(/^0x/, '').padStart(64, '0');
  if (/^uint\d+$/.test(valueType)) return BigInt('0x' + padded).toString();
  if (valueType === 'bool') return padded === '0'.repeat(63) + '1';
  if (valueType === 'address') return '0x' + padded.slice(-40);
  if (/^int\d+$/.test(valueType)) return BigInt.asIntN(Number(valueType.slice(3)), BigInt('0x' + padded)).toString();
  throw new Error(`unsupported storage value type: ${valueType}`);
}

async function readStorage(evm, contract, read) {
  if (read.kind === 'direct') {
    const slot = hexToBytes('0x' + word(read.slotIndex));
    const raw = await evm.stateManager.getStorage(contract, slot);
    return { slot: '0x' + word(read.slotIndex), value: decodeStorageValue(read.valueType, hex(raw)) };
  }
  let keyBytes;
  if (read.keyType === 'string') {
    keyBytes = utf8ToBytes(read.key);
  } else if (read.keyType === 'bytes') {
    keyBytes = hexToBytes(read.key);
  } else {
    keyBytes = hexToBytes('0x' + encodeStatic(read.keyType, read.key));
  }
  const slotWord = word(read.slotIndex);
  // Solidity mapping slots are keccak256(h(key) . slot), where h is the
  // 32-byte ABI word for value keys and the raw bytes for string/bytes keys.
  const slot = keccak256(concatBytes(keyBytes, hexToBytes('0x' + slotWord)));
  const raw = await evm.stateManager.getStorage(contract, slot);
  return { slot: hex(slot), value: decodeStorageValue(read.valueType, hex(raw)) };
}

async function main() {
  const request = JSON.parse(fs.readFileSync(0, 'utf8'));
  const compiled = request.bytecode
    ? {
        name: request.contract_name || 'PrebuiltContract',
        abi: request.abi || [],
        bytecode: request.bytecode,
      }
    : compile(request.source);
  const common = new Common({ chain: Mainnet, hardfork: Hardfork.Cancun });
  const block = request.block
    ? createBlock(
        {
          header: {
            number: BigInt(request.block.number),
            timestamp: BigInt(request.block.timestamp),
            gasLimit: GAS,
          },
        },
        { common, skipConsensusFormatValidation: true },
      )
    : undefined;
  const evm = await createEVM({ common });
  evm._abi = compiled.abi;
  const deployer = createAddressFromString(request.deployCaller || '0x00000000000000000000000000000000000000ee');
  await evm.stateManager.putAccount(deployer, createAccount({ nonce: 0n, balance: 10n ** 24n }));
  const contract = createAddressFromString('0x00000000000000000000000000000000000000aa');
  const deployResult = await evm.runCall({
    caller: deployer,
    data: hexToBytes(compiled.bytecode),
    gasLimit: 10_000_000n,
    ...(block ? { block } : {}),
  });
  if (deployResult.execResult.exceptionError) {
    throw new Error('deployment failed: ' + deployResult.execResult.exceptionError.error + ' ' + hex(deployResult.execResult.returnValue));
  }
  if (!deployResult.createdAddress) throw new Error('deployment did not return a created address');
  const deployed = deployResult.createdAddress;
  const deployGasUsed = String(
    deployResult.execResult.executionGasUsed ?? deployResult.execResult.gasUsed ?? 0n,
  );
  const deployedCode = hex(await evm.stateManager.getCode(deployed));
  let auxDeployed = null;
  if (request.auxSource) {
    const auxCompiled = compile(request.auxSource);
    const auxDeployer = createAddressFromString('0x00000000000000000000000000000000000000dd');
    await evm.stateManager.putAccount(auxDeployer, createAccount({ nonce: 0n, balance: 10n ** 24n }));
    const auxDeploy = await evm.runCall({
      caller: auxDeployer,
      data: hexToBytes(auxCompiled.bytecode),
      gasLimit: GAS,
      ...(block ? { block } : {}),
    });
    if (auxDeploy.execResult.exceptionError) {
      throw new Error(
        'auxiliary deployment failed: ' +
          auxDeploy.execResult.exceptionError.error +
          ' ' +
          hex(auxDeploy.execResult.returnValue),
      );
    }
    if (!auxDeploy.createdAddress) throw new Error('auxiliary deployment did not return an address');
    auxDeployed = auxDeploy.createdAddress;
    evm._abi = compiled.abi.concat(auxCompiled.abi);
  }
  const resolveAux = (value) => {
    if (value === '$aux' && auxDeployed) return hex(auxDeployed.bytes);
    return value;
  };
  const calls = [];
  for (const call of request.calls || []) {
    const entry = compiled.abi.find((item) => item.type === 'function' && item.name === call.name);
    if (!entry) throw new Error(`unknown function ${call.name}`);
    const types = entry.inputs.map((input) => input.type);
    const selectorHex = selector(`${entry.name}(${types.join(',')})`);
    const argsHex = encodeArgs(types, (call.args || []).map(resolveAux));
    const caller = createAddressFromString(call.caller || request.deployCaller || '0x00000000000000000000000000000000000000ee');
    const data = toBytes(selectorHex + argsHex);
    const value = call.value === undefined ? 0n : BigInt(call.value);
    const account = await evm.stateManager.getAccount(caller);
    if (!account || account.balance < value) {
      await evm.stateManager.putAccount(
        caller,
        createAccount({ nonce: account?.nonce ?? 0n, balance: 2n ** 255n }),
      );
    }
    const { output } = await runCall(evm, caller, deployed, data, value, block);
    calls.push({ name: call.name, ...output });
  }
  const storage = [];
  for (const read of request.storageReads || []) {
    storage.push({ lookup: read, ...(await readStorage(evm, deployed, read)) });
  }
  const balances = [];
  for (const address of request.balanceReads || []) {
    const accountAddress = createAddressFromString(resolveAux(address));
    const account = await evm.stateManager.getAccount(accountAddress);
    balances.push({
      address: hex(accountAddress.bytes),
      balance: (account?.balance ?? 0n).toString(),
    });
  }
  const contractAccount = await evm.stateManager.getAccount(deployed);
  process.stdout.write(
    JSON.stringify({
      contract: compiled.name,
      deployed: hex(deployed.bytes),
      deployGasUsed,
      deployedCode,
      calls,
      storage,
      balances,
      contractBalance: (contractAccount?.balance ?? 0n).toString(),
      auxDeployed: auxDeployed ? hex(auxDeployed.bytes) : null,
    }),
  );
}

main().catch((error) => {
  process.stderr.write((error && error.stack) || String(error));
  process.exit(1);
});
