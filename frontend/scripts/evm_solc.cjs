#!/usr/bin/env node
'use strict';

// Test/prototype helper: compile generated Canvas Solidity with the pinned
// `solc` npm package and resolve the same import roots as evm_harness.cjs.
// Request JSON on stdin: { source, contract_name, optimizer: {enabled, runs},
// evm_version }. Prints one JSON object with ABI and 0x-prefixed bytecode.

const fs = require('fs');
const path = require('path');

function fail(message) {
  process.stderr.write(`evm_solc: ${message}\n`);
  process.exit(1);
}

function readRequest() {
  let raw;
  try {
    raw = fs.readFileSync(0, 'utf8');
  } catch (error) {
    fail(`could not read request from stdin: ${error.message}`);
  }
  try {
    return JSON.parse(raw);
  } catch (error) {
    fail(`invalid request JSON: ${error.message}`);
  }
}

function compile(request) {
  const frontendRoot = path.resolve(__dirname, '..');
  const sources = { 'Contract.sol': { content: request.source } };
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
        throw new Error(`unsupported Solidity import in EVM build: ${specifier}`);
      }
      if (seen.has(childUnit)) continue;
      seen.add(childUnit);
      const filePath = path.join(frontendRoot, 'node_modules', ...childUnit.split('/'));
      let childContent;
      try {
        childContent = fs.readFileSync(filePath, 'utf8');
      } catch (error) {
        throw new Error(`could not read Solidity import ${specifier} from ${filePath}: ${error.message}`);
      }
      sources[childUnit] = { content: childContent };
      collectImports(childUnit, childContent);
    }
  };
  collectImports('Contract.sol', request.source);
  const optimizer = request.optimizer || {};
  const input = {
    language: 'Solidity',
    sources,
    settings: {
      evmVersion: request.evm_version,
      optimizer: {
        enabled: Boolean(optimizer.enabled),
        runs: Number(optimizer.runs),
      },
      outputSelection: {
        '*': {
          '*': ['abi', 'evm.bytecode.object', 'evm.deployedBytecode.object'],
        },
      },
    },
  };
  let output;
  try {
    output = JSON.parse(solc.compile(JSON.stringify(input)));
  } catch (error) {
    throw new Error(`solc failed: ${String(error)}`);
  }
  const errors = (output.errors || []).filter((item) => item.severity === 'error');
  if (errors.length > 0) {
    throw new Error(errors.map((item) => item.formattedMessage || item.message).join('\n'));
  }
  const contracts = output.contracts && output.contracts['Contract.sol'];
  if (!contracts) throw new Error('solc produced no Contract.sol outputs');
  const compiled = contracts[request.contract_name];
  if (!compiled) {
    throw new Error(
      `solc output does not contain contract ${request.contract_name}; found: ${Object.keys(contracts).join(', ')}`
    );
  }
  const creation = compiled.evm && compiled.evm.bytecode && compiled.evm.bytecode.object;
  const runtime =
    compiled.evm && compiled.evm.deployedBytecode && compiled.evm.deployedBytecode.object;
  if (!creation) {
    throw new Error(`solc produced empty creation bytecode for ${request.contract_name}`);
  }
  if (!runtime) {
    throw new Error(`solc produced empty runtime bytecode for ${request.contract_name}`);
  }
  return {
    compiler_version: solc.version(),
    contract_name: request.contract_name,
    abi: compiled.abi,
    bytecode: '0x' + creation,
    runtime_bytecode: '0x' + runtime,
    warnings: (output.errors || [])
      .filter((item) => item.severity === 'warning')
      .map((item) => item.formattedMessage || item.message),
  };
}

let solc;
try {
  solc = require('solc');
} catch (error) {
  fail(`pinned solc package is unavailable (run npm install in frontend): ${error.message}`);
}

const request = readRequest();
try {
  const result = compile(request);
  process.stdout.write(JSON.stringify(result) + '\n');
} catch (error) {
  fail(String(error.message || error));
}
