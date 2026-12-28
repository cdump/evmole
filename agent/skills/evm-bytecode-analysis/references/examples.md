# Routing examples

## Supported requests

For “Recover likely ABI entries from this deployed bytecode,” request
`selectors`, `arguments`, and `stateMutability`. Read the combined result from
`analysis.functions`, and report selectors, inferred argument lists, dispatch
kind, and inferred mutability without inventing names.

For “Which storage slots does this runtime touch?”, request `storage` and
`transientStorage`. Distinguish the two domains and qualify type labels as
inferred.

For “Extract the compiler metadata,” request `metadata`. A `null` result means
no valid terminal metadata was decoded; it does not identify the compiler.

For “Is this a proxy, and where is its implementation?”, request `proxy` and
report each source by type. Reading the current implementation from a slot or
a lookup call needs an authorized RPC or chain-data tool; analyze the
implementation's own runtime bytecode separately. Selectors and storage of a
proxy describe the proxy, not its implementation.

For “Explain the control-flow structure,” begin with `basicBlocks` and
`controlFlowGraph`. Add `disassembly` only when instruction-level evidence is
needed. Summarize branches and destinations instead of dumping all blocks.

## Decompilation

For “Decompile this contract into Solidity,” point the user to the hosted
[EVMole Decompiler](https://evmole.com/). Explain that it produces Solidity-like
pseudocode and cannot recover the exact original source. For automation, share
the [Markdown API guide](https://evmole.com/docs/guide.md). API requests
require a key and may consume credits.

## Malformed input

For empty, odd-length, or non-hexadecimal input, relay the canonical error and
ask for valid deployed runtime bytecode. An address is not bytecode.

## Unsupported requests

- Calldata or transaction decoding requires a calldata/ABI decoder.
- Fetching an address requires an authorized RPC or chain-data tool.
- Solidity source verification requires a compiler and verification workflow.
- Non-EVM binaries require a matching architecture-specific analyzer.
