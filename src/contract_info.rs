use crate::{CborMetadata, DynSolType, ProxySource, Selector, StateMutability, StorageRecord};
use crate::{
    arguments::function_arguments,
    control_flow_graph::basic_blocks,
    control_flow_graph::{ControlFlowGraph, control_flow_graph},
    evm::code_iterator::disassemble,
    proxy::contract_proxy,
    selectors::function_selectors,
    state_mutability::MutabilityAnalysis,
    storage::contract_storage,
};

/// Describes where a selector is dispatched in the runtime bytecode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum SelectorDispatch {
    /// The selector appears in the normal external-function dispatcher.
    Abi,
    /// The selector appears in dispatch logic reached through the fallback path.
    Fallback,
}

impl SelectorDispatch {
    /// Returns the stable lowercase representation used by language bindings.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Abi => "abi",
            Self::Fallback => "fallback",
        }
    }
}

/// Represents a selector-bearing smart contract entry point.
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Function {
    /// Function selector (4 bytes)
    #[cfg_attr(
        feature = "serde",
        serde(serialize_with = "crate::serialize::selector")
    )]
    pub selector: Selector,

    /// The starting byte offset within the EVM bytecode for the function body
    #[cfg_attr(feature = "serde", serde(rename = "bytecodeOffset"))]
    pub bytecode_offset: usize,

    /// Where the selector is dispatched in the runtime bytecode.
    pub dispatch: SelectorDispatch,

    /// Function arguments
    #[cfg_attr(
        feature = "serde",
        serde(serialize_with = "crate::serialize::arguments")
    )]
    pub arguments: Option<Vec<DynSolType>>,

    /// State mutability
    #[cfg_attr(
        feature = "serde",
        serde(
            serialize_with = "crate::serialize::state_mutability",
            rename = "stateMutability"
        )
    )]
    pub state_mutability: Option<StateMutability>,
}

/// Contains analyzed information about a smart contract
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Contract {
    /// List of contract functions with their metadata
    pub functions: Option<Vec<Function>>,

    /// Persistent contract storage layout
    pub storage: Option<Vec<StorageRecord>>,

    /// Transient contract storage accesses and inferred layout
    #[cfg_attr(feature = "serde", serde(rename = "transientStorage"))]
    pub transient_storage: Option<Vec<StorageRecord>>,

    /// Disassembled code
    pub disassembled: Option<Vec<(usize, String)>>,

    /// Basic blocks representing sequences of instructions that execute sequentially
    #[cfg_attr(feature = "serde", serde(rename = "basicBlocks"))]
    pub basic_blocks: Option<Vec<(usize, usize)>>,

    /// Control flow graph representing the program's execution paths
    #[cfg_attr(feature = "serde", serde(rename = "controlFlowGraph"))]
    pub control_flow_graph: Option<ControlFlowGraph>,

    /// Terminal CBOR metadata, when requested and valid.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub metadata: Option<CborMetadata>,

    /// Possible implementation sources inferred from the runtime. `None` means the analysis was
    /// not requested. An empty list means no source was found. When several sources are returned,
    /// the active one can depend on the caller or contract state. Their order carries no priority.
    ///
    /// Only a fallback that forwards the incoming calldata by DELEGATECALL counts. An
    /// implementation contract, such as a UUPS implementation or a diamond facet, is not a proxy
    /// and gets an empty list.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub proxy: Option<Vec<ProxySource>>,
}

/// Builder for configuring contract analysis parameters
///
/// See [`contract_info`] for usage examples.
#[derive(Default)]
pub struct ContractInfoArgs<'a> {
    code: &'a [u8],

    need_selectors: bool,
    need_arguments: bool,
    need_state_mutability: bool,
    need_storage: bool,
    need_disassemble: bool,
    need_basic_blocks: bool,
    need_control_flow_graph: bool,
    need_metadata: bool,
    need_proxy: bool,
}

impl<'a> ContractInfoArgs<'a> {
    /// Creates a new instance of contract analysis configuration
    ///
    /// # Arguments
    ///
    /// * `code` - A slice of deployed contract bytecode
    pub fn new(code: &'a [u8]) -> Self {
        ContractInfoArgs {
            code,
            ..Default::default()
        }
    }

    /// Enables the extraction of function selectors
    pub fn with_selectors(mut self) -> Self {
        self.need_selectors = true;
        self
    }

    /// Enables the extraction of function arguments
    pub fn with_arguments(mut self) -> Self {
        self.need_selectors = true;
        self.need_arguments = true;
        self
    }

    /// Enables the extraction of state mutability
    pub fn with_state_mutability(mut self) -> Self {
        self.need_selectors = true;
        self.need_state_mutability = true;
        self
    }

    /// Enables extraction of persistent and transient storage layouts
    pub fn with_storage(mut self) -> Self {
        self.need_selectors = true;
        self.need_arguments = true;
        self.need_storage = true;
        self
    }

    /// Enables disassemble bytecodes into individual opcodes
    pub fn with_disassemble(mut self) -> Self {
        self.need_disassemble = true;
        self
    }

    /// Enables the extraction of basic blocks from the bytecode
    pub fn with_basic_blocks(mut self) -> Self {
        self.need_basic_blocks = true;
        self
    }

    /// Enables the generation of a control flow graph (CFG)
    pub fn with_control_flow_graph(mut self) -> Self {
        self.need_basic_blocks = true;
        self.need_control_flow_graph = true;
        self
    }

    /// Enables extraction of terminal CBOR metadata.
    pub fn with_metadata(mut self) -> Self {
        self.need_metadata = true;
        self
    }

    /// Infers possible proxy implementation sources.
    ///
    /// ```rust
    /// use evmole::{contract_info, ContractInfoArgs, ProxySource};
    ///
    /// let code = alloy_primitives::hex!("363d3d373d3d3d363d6007545af43d82803e903d91601957fd5bf3");
    /// let info = contract_info(ContractInfoArgs::new(&code).with_proxy());
    /// let sources = info.proxy.unwrap();
    /// assert!(matches!(&sources[..], [ProxySource::Storage(at)]
    ///     if at.slot[31] == 7 && at.offset == 0 && at.size == 20));
    /// ```
    pub fn with_proxy(mut self) -> Self {
        self.need_proxy = true;
        self
    }
}

/// Extracts information about a smart contract from its EVM bytecode.
///
/// # Parameters
///
/// - `args`: A [`ContractInfoArgs`] instance specifying what data to extract from the provided
///   bytecode. Use the builder-style methods on `ContractInfoArgs` (e.g., `.with_selectors()`,
///   `.with_arguments()`) to enable specific analyses.
///
/// # Returns
///
/// Returns a [`Contract`] object containing the requested smart contract information. The
/// `Contract` struct wraps optional fields depending on the configuration provided in `args`.
/// # Examples
///
/// ```
/// use evmole::{ContractInfoArgs, SelectorDispatch, StateMutability, contract_info};
/// use alloy_primitives::hex;
///
/// let code = hex::decode("6080604052348015600e575f80fd5b50600436106030575f3560e01c80632125b65b146034578063b69ef8a8146044575b5f80fd5b6044603f3660046046565b505050565b005b5f805f606084860312156057575f80fd5b833563ffffffff811681146069575f80fd5b925060208401356001600160a01b03811681146083575f80fd5b915060408401356001600160e01b0381168114609d575f80fd5b80915050925092509256").unwrap();
///
/// // Extract function selectors and their state mutability
/// let args = ContractInfoArgs::new(&code)
///     .with_selectors()
///     .with_state_mutability();
///
/// let info = contract_info(args);
/// let fns = info.functions.unwrap();
/// assert_eq!(fns.len(), 2);
/// assert_eq!(fns[0].selector, [0x21, 0x25, 0xb6, 0x5b]);
/// assert_eq!(fns[0].dispatch, SelectorDispatch::Abi);
/// assert_eq!(fns[0].state_mutability, Some(StateMutability::Pure));
/// ```
pub fn contract_info(args: ContractInfoArgs) -> Contract {
    const GAS_LIMIT: u32 = 0;

    let metadata = (args.need_metadata || args.need_selectors)
        .then(|| crate::metadata::extract(args.code))
        .flatten();

    let selectors = args
        .need_selectors
        .then(|| function_selectors(args.code, GAS_LIMIT, metadata.as_ref()).0);
    let need_mutability =
        args.need_state_mutability && selectors.as_ref().is_some_and(|s| !s.is_empty());
    let need_blocks = args.need_basic_blocks || need_mutability;
    let (basic_blocks, control_flow_graph, mutability) = if need_blocks {
        let bb = basic_blocks(args.code);
        // Use the original blocks before CFG resolution splits or removes them.
        let mutability = need_mutability.then(|| MutabilityAnalysis::new(args.code, bb.values()));
        let blocks = args
            .need_basic_blocks
            .then(|| bb.values().map(|bl| (bl.start, bl.end)).collect());
        let cfg = args
            .need_control_flow_graph
            .then(|| control_flow_graph(args.code, bb));
        (blocks, cfg, mutability)
    } else {
        (None, None, None)
    };

    let functions = selectors.map(|selectors| {
        selectors
            .into_iter()
            .map(|(selector, (bytecode_offset, dispatch))| Function {
                selector,
                dispatch,
                arguments: if args.need_arguments {
                    Some(function_arguments(
                        args.code,
                        &selector,
                        bytecode_offset,
                        GAS_LIMIT,
                    ))
                } else {
                    None
                },
                state_mutability: mutability
                    .as_ref()
                    .map(|analysis| analysis.function(&selector, bytecode_offset)),
                bytecode_offset,
            })
            .collect::<Vec<_>>()
    });

    //TODO: filter fns by state_mutability if available
    let storage_analysis = args.need_storage.then(|| {
        let fns = functions
            .as_ref()
            .expect("enabled on with_storage()")
            .iter()
            .map(|f| (f.selector, f.bytecode_offset, f.arguments.as_ref().unwrap()));
        contract_storage(args.code, fns, GAS_LIMIT)
    });
    let (storage, transient_storage) = storage_analysis.map_or((None, None), |layouts| {
        (Some(layouts.storage), Some(layouts.transient_storage))
    });

    let disassembled = args.need_disassemble.then(|| disassemble(args.code));

    let proxy = args.need_proxy.then(|| contract_proxy(args.code));

    let metadata = metadata.filter(|_| args.need_metadata);

    Contract {
        functions,
        storage,
        transient_storage,
        disassembled,
        basic_blocks,
        control_flow_graph,
        metadata,
        proxy,
    }
}
