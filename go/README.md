# EVMole Go

Go bindings for [EVMole](https://github.com/cdump/evmole), which analyzes deployed EVM bytecode, even for unverified contracts. It finds function selectors, infers their arguments and state mutability, recovers persistent and transient storage layouts, detects proxy implementation sources, builds control-flow graphs, and extracts CBOR metadata.

**[EVMole Decompiler](https://evmole.com/)** is a separate hosted service built on this library. It decompiles EVM bytecode into Solidity-like pseudocode and checks reconstructed functions against the original bytecode.

[Hosted decompiler API](https://evmole.com/docs) · [Example JSON response](https://evmole.com/docs/weth9.json)

## Features

- **No CGO required** - Pure Go implementation using WebAssembly (wazero)
- **Cross-platform** - Works on Linux, macOS, Windows (amd64, arm64)
- **Reusable analyzer** - Create once, analyze many contracts efficiently

## Installation

```bash
go get github.com/cdump/evmole/go
```

Tagged `go/v*` releases embed the WASM binary. If you are building the Go package from a checkout of this repository, run `make wasm` in `go/` first.

## Usage

### Basic Usage

```go
package main

import (
    "context"
    "encoding/hex"
    "fmt"
    "log"

    "github.com/cdump/evmole/go"
)

func main() {
    ctx := context.Background()

    bytecode, _ := hex.DecodeString("6080604052...") // Your contract bytecode

    info, err := evmole.ContractInfo(ctx, bytecode, evmole.Options{
        Selectors:       true,
        Arguments:       true,
        StateMutability: true,
    })
    if err != nil {
        log.Fatal(err)
    }

    for _, fn := range info.Functions {
        fmt.Printf("Selector: %s\n", fn.Selector)
        if fn.Arguments != nil {
            fmt.Printf("  Arguments: %s\n", *fn.Arguments)
        }
        if fn.StateMutability != nil {
            fmt.Printf("  State Mutability: %s\n", *fn.StateMutability)
        }
    }
}
```

### Efficient Batch Processing

For analyzing multiple contracts, create an analyzer once and reuse it:

```go
// Create analyzer
analyzer, err := evmole.NewAnalyzer(ctx)
if err != nil {
    log.Fatal(err)
}
defer analyzer.Close(ctx)

// Analyze multiple contracts efficiently
for _, bytecode := range contracts {
    info, err := analyzer.ContractInfo(ctx, bytecode, evmole.Options{
        Selectors: true,
    })
    if err != nil {
        log.Printf("Error: %v", err)
        continue
    }
    // Process info...
}
```

### Storage Layout Analysis

```go
info, err := evmole.ContractInfo(ctx, bytecode, evmole.Options{
    Storage: true,  // Note: also enables Selectors and Arguments
})

for _, record := range info.Storage {
    fmt.Printf("Slot: %s\n", record.Slot)
    fmt.Printf("  Type: %s\n", record.Type)
    fmt.Printf("  Offset: %d\n", record.Offset)
    fmt.Printf("  Reads: %v\n", record.Reads)
    fmt.Printf("  Writes: %v\n", record.Writes)
}

for _, record := range info.TransientStorage {
    fmt.Printf("Transient slot: %s\n", record.Slot)
    fmt.Printf("  Type: %s\n", record.Type)
    fmt.Printf("  Offset: %d\n", record.Offset)
    fmt.Printf("  Reads: %v\n", record.Reads)
    fmt.Printf("  Writes: %v\n", record.Writes)
}
```

### Control Flow Graph

```go
info, err := evmole.ContractInfo(ctx, bytecode, evmole.Options{
    ControlFlowGraph: true,  // Note: also enables BasicBlocks
})

// Build a map from block ID to bytecode start offset
idToStart := make(map[int]int, len(info.ControlFlowGraph.Blocks))
for _, b := range info.ControlFlowGraph.Blocks {
    idToStart[b.ID] = b.Start
}

for _, block := range info.ControlFlowGraph.Blocks {
    fmt.Printf("Block %d-%d: ", block.Start, block.End)
    switch block.Type.Kind {
    case evmole.BlockKindTerminate:
        fmt.Printf("Terminate(success=%v)\n", block.Type.Terminate.Success)
    case evmole.BlockKindJump:
        fmt.Printf("Jump(to=%d)\n", idToStart[block.Type.Jump.To])
    case evmole.BlockKindJumpi:
        fmt.Printf("Jumpi(true=%d, false=%d)\n",
            idToStart[block.Type.Jumpi.TrueTo], idToStart[block.Type.Jumpi.FalseTo])
    }
}
```

### Disassembly

```go
info, err := evmole.ContractInfo(ctx, bytecode, evmole.Options{
    Disassemble: true,
})

for _, instr := range info.Disassembled {
    fmt.Printf("%04x: %s\n", instr.Offset, instr.Opcode)
}
```

## API Reference

### Options

| Field | Description |
|-------|-------------|
| `Selectors` | Extract function selectors (4-byte signatures) |
| `Arguments` | Extract function parameter types |
| `StateMutability` | Detect function state mutability (pure/view/payable/nonpayable) |
| `Storage` | Extract persistent and transient storage layouts (enables Selectors and Arguments) |
| `Disassemble` | Disassemble bytecode into opcodes |
| `BasicBlocks` | Extract basic blocks |
| `ControlFlowGraph` | Generate control flow graph (enables BasicBlocks) |
| `Metadata` | Extract string-keyed values from terminal length-suffixed CBOR metadata |
| `Proxy` | Infer possible implementation sources |

### Types

#### Contract
```go
type Contract struct {
    Functions        []Function
    Storage          []StorageRecord
    TransientStorage []StorageRecord
    Disassembled     []Instruction
    BasicBlocks      []BasicBlock
    ControlFlowGraph *ControlFlowGraph
    Metadata         *CborMetadata
    Proxy            []ProxySource
}
```

#### Function
```go
type Function struct {
    Selector        string   // e.g., "a9059cbb"
    BytecodeOffset  int      // Entry point in bytecode
    Dispatch        SelectorDispatch // "abi" or "fallback"
    Arguments       *string  // e.g., "uint256,address[]"
    StateMutability *string  // "pure", "view", "payable", "nonpayable"
}

type SelectorDispatch string

const (
    SelectorDispatchABI      SelectorDispatch = "abi"
    SelectorDispatchFallback SelectorDispatch = "fallback"
)
```

#### StorageRecord
```go
type StorageRecord struct {
    Slot   string   // 32-byte hex slot
    Offset int      // Byte offset within slot (0-31)
    Type   string   // e.g., "uint256", "mapping(address => uint256)"
    Reads  []string // Function selectors that read
    Writes []string // Function selectors that write
}
```

#### Block
```go
type Block struct {
    ID    int       // Unique block identifier (CFG key)
    Start int       // Byte offset where the block's first opcode begins
    End   int       // Byte offset where the block's last opcode begins
    Type  BlockType // Control flow type
}
```

Jump destination fields (`Jump.To`, `Jumpi.TrueTo`, `Jumpi.FalseTo`, `DynamicJumpi.FalseTo`, `DynamicJump.To`) are **block IDs**, not bytecode offsets. Use `Block.Start` (looked up by ID) to get the actual bytecode offset.

#### ProxySource
```go
type ProxySource struct {
    Kind    ProxySourceKind // see below
    Address string          // ProxySourceAddress, ProxySourceEip7702
    Storage *StorageRef     // ProxySourceStorage
    Call    *ProxyCall      // ProxySourceCall
}

type ProxyCall struct {
    Address  ProxyValue
    Selector *string // nil: empty calldata
    Args     []ProxyValue
}

type ProxyValue struct {
    Kind    ProxyValueKind // ProxyValueConstant or ProxyValueStorage
    Value   string         // ProxyValueConstant
    Storage *StorageRef    // ProxyValueStorage
}

type StorageRef struct {
    Slot   string
    Offset uint8 // bytes from the slot's low end
    Size   uint8
}
```

`Contract.Proxy` is nil unless requested. An empty slice means no source was found. Only a
fallback that forwards the incoming calldata by DELEGATECALL counts. An implementation contract,
such as a UUPS implementation or a diamond facet, is not a proxy and gets an empty slice. Switch
on `source.Kind`:

| Kind | The implementation address is |
|------|-------------------------------|
| `ProxySourceAddress` | a fixed address in the code |
| `ProxySourceStorage` | in one of the proxy's own storage slots |
| `ProxySourceCall` | what a beacon or registry returns for the call |
| `ProxySourcePerSelector` | chosen by the incoming selector |
| `ProxySourceEip7702` | the address an EIP-7702 account delegates to |

When several sources are found, the active one can depend on the caller or contract state.
Addresses, including literal callees, are 40 lowercase hex digits without a prefix. Slots and
literal argument words use 64 digits, and selectors use eight.

## Thread Safety

The `Analyzer` type is safe for concurrent use from multiple goroutines. Internally, it uses a mutex to serialize WASM execution (since WASM is single-threaded). For high-concurrency workloads, consider creating a pool of analyzers.
