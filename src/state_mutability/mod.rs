use crate::{
    Selector, StateMutability,
    collections::HashMap,
    control_flow_graph::{Block, BlockType},
    evm::{
        U256, VAL_0_B,
        code_iterator::iterate_code,
        element::Element,
        op,
        vm::{StepResult, Vm},
    },
    utils::{elabel, execute_until_function_start, match_first_two},
};

mod calldata;
use calldata::CallDataImpl;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Label {
    /// Depends on the call value, not necessarily equal to it
    CallValue,
    ConstZero,
}

const fn create_opcode_lookup_table<const N: usize>(ops: [op::OpCode; N]) -> [bool; 256] {
    let mut res = [false; 256];
    let mut i = 0;
    while i < N {
        res[ops[i] as usize] = true;
        i += 1;
    }
    res
}

const OP_NOT_VIEW: [bool; 256] = create_opcode_lookup_table([
    op::CALL,
    op::CALLCODE,
    op::CREATE,
    op::CREATE2,
    op::DELEGATECALL,
    op::LOG0,
    op::LOG1,
    op::LOG2,
    op::LOG3,
    op::LOG4,
    op::SELFDESTRUCT,
    op::SSTORE,
    op::TSTORE,
]);

const OP_NOT_PURE: [bool; 256] = create_opcode_lookup_table([
    op::ADDRESS,
    op::BALANCE,
    op::BASEFEE,
    op::BLOBBASEFEE,
    op::BLOBHASH,
    op::BLOCKHASH,
    op::CALLER,
    op::CALLVALUE,
    op::CHAINID,
    op::COINBASE,
    op::EXTCODECOPY,
    op::EXTCODEHASH,
    op::EXTCODESIZE,
    op::GAS,
    op::GASLIMIT,
    op::GASPRICE,
    op::NUMBER,
    op::ORIGIN,
    op::PREVRANDAO,
    op::SELFBALANCE,
    op::SLOAD,
    op::TLOAD,
    op::STATICCALL,
    op::TIMESTAMP,
]);

fn analyze_payable(
    mut vm: Vm<Label, CallDataImpl>,
    gas_limit: u32,
    call_value: u32,
) -> (bool, u32) {
    let mut gas_used = 0;
    let mut last_jumpi_callvalue = false;

    while !vm.stopped {
        let ret = match vm.step() {
            Ok(v) => v,
            Err(_e) => {
                // println!("{}", _e);
                break;
            }
        };
        gas_used += ret.gas_used;
        if gas_used > gas_limit {
            break;
        }

        match ret {
            StepResult {
                op: op::CALLVALUE, ..
            } => {
                if let Ok(s) = vm.stack.peek_mut() {
                    s.data = U256::from(call_value).to_be_bytes();
                    s.label = Some(Label::CallValue);
                } else {
                    break;
                }
            }

            StepResult {
                op: op::ISZERO,
                args: [elabel!(Label::CallValue), ..],
                ..
            } => {
                vm.stack
                    .peek_mut()
                    .expect("results is always pushed in vm.rs")
                    .label = Some(Label::CallValue);
            }

            StepResult {
                op: op::AND | op::OR | op::XOR | op::MUL,
                ref args,
                ..
            } if args.iter().any(|arg| arg.label == Some(Label::CallValue)) => {
                vm.stack
                    .peek_mut()
                    .expect("results is always pushed in vm.rs")
                    .label = Some(Label::CallValue);
            }

            // Unknown reads (SLOAD, CALLDATALOAD, ...) are also 0 in this VM, so only a pushed
            // zero proves that `EQ` is a zero check and not `msg.value == price`.
            StepResult {
                op: op::PUSH0..=op::PUSH32,
                ..
            } => {
                if let Ok(s) = vm.stack.peek_mut()
                    && s.data == VAL_0_B
                {
                    s.label = Some(Label::ConstZero);
                }
            }

            StepResult {
                op: op::EQ,
                args: match_first_two!(elabel!(Label::ConstZero), elabel!(Label::CallValue)),
                ..
            } => {
                vm.stack
                    .peek_mut()
                    .expect("results is always pushed in vm.rs")
                    .label = Some(Label::CallValue);
            }

            StepResult {
                op: op::JUMPI,
                args: [_, sa, ..],
                ..
            } => {
                last_jumpi_callvalue = sa.label == Some(Label::CallValue);
            }

            StepResult {
                op: op::REVERT,
                args: [_, sa, ..],
                ..
            } if last_jumpi_callvalue && sa.data == VAL_0_B => {
                return (false, gas_used);
            }

            _ => (),
        }
    }
    (true, gas_used)
}

// A single write rules out both pure and view, even on a path that later reverts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Effect {
    Pure,
    Read,
    Write,
}

impl Effect {
    fn of(op: op::OpCode) -> Self {
        if OP_NOT_VIEW[op as usize] {
            Self::Write
        } else if OP_NOT_PURE[op as usize] {
            Self::Read
        } else {
            Self::Pure
        }
    }
}

/// Shared by all selectors. A block entry contains the strongest effect along
/// its static paths, or None if the VM needs to resolve a jump.
pub(crate) struct MutabilityAnalysis<'a> {
    code: &'a [u8],
    decisions: Vec<Option<Effect>>,
}

impl<'a> MutabilityAnalysis<'a> {
    pub(crate) fn new<'b>(code: &'a [u8], blocks: impl Iterator<Item = &'b Block>) -> Self {
        let mut decisions = vec![None; code.len()];
        let mut parents: HashMap<usize, Vec<usize>> = HashMap::default();
        let mut pending = Vec::new();

        for block in blocks {
            let start = block.start;
            let mut effect = Effect::Pure;
            for (_, instruction) in iterate_code(code, start, Some(block.end)) {
                effect = effect.max(Effect::of(instruction.op));
                if effect == Effect::Write {
                    break;
                }
            }

            // The splitter also uses Terminate for bad jumps and can reduce a
            // malformed JUMPI to a Jump. Only shortcut actual terminal opcodes.
            let last = code[block.end];
            decisions[start] = match block.btype {
                _ if effect == Effect::Write => Some(Effect::Write),
                _ if matches!(last, op::STOP | op::RETURN | op::REVERT | op::INVALID) => {
                    Some(effect)
                }
                BlockType::Jump { to } if last != op::JUMPI => {
                    parents.entry(to).or_default().push(start);
                    Some(effect)
                }
                BlockType::Jumpi { true_to, false_to } => {
                    parents.entry(true_to).or_default().push(start);
                    parents.entry(false_to).or_default().push(start);
                    Some(effect)
                }
                _ => None,
            };
            if decisions[start] != Some(Effect::Pure) {
                pending.push(start);
            }
        }

        // Propagate back through static jumps, including loops. A write on
        // either arm settles the result even if the other has a dynamic jump.
        // Each entry can only move from Pure to Read to unknown to Write.
        while let Some(pc) = pending.pop() {
            let Some(preds) = parents.get(&pc) else {
                continue;
            };
            for &pred in preds {
                let merged = match (decisions[pred], decisions[pc]) {
                    (Some(Effect::Write), _) | (_, Some(Effect::Write)) => Some(Effect::Write),
                    (Some(a), Some(b)) => Some(a.max(b)),
                    _ => None,
                };
                if decisions[pred] != merged {
                    decisions[pred] = merged;
                    pending.push(pred);
                }
            }
        }
        Self { code, decisions }
    }

    fn decision(&self, pc: usize) -> Option<Effect> {
        self.decisions.get(pc).copied().flatten()
    }

    fn analyze_view_pure(
        &self,
        mut vm: Vm<Label, CallDataImpl>,
        result: &mut Effect,
        gas_limit: u32,
        depth: u32,
    ) -> u32 {
        let mut gas_used = 0;
        while !vm.stopped && *result != Effect::Write {
            if let Some(decision) = self.decision(vm.pc) {
                *result = (*result).max(decision);
                break;
            }
            let Ok(ret) = vm.step() else { break };
            gas_used += ret.gas_used;
            if gas_used > gas_limit {
                break;
            }

            *result = (*result).max(Effect::of(ret.op));
            if ret.op != op::JUMPI || depth >= 8 || gas_used == gas_limit {
                continue;
            }

            // Only clone the stack and memory when both successors need them.
            let other_pc = usize::try_from(&ret.args[0]).expect("set to usize in vm.rs");
            if let Some(decision) = self.decision(other_pc) {
                *result = (*result).max(decision);
                continue;
            }
            let branch_limit = (gas_limit - gas_used) / 2;
            if let Some(decision) = self.decision(vm.pc) {
                *result = (*result).max(decision);
                vm.pc = other_pc;
                return gas_used + self.analyze_view_pure(vm, result, branch_limit, depth + 1);
            }
            let mut other = vm.fork();
            other.pc = other_pc;
            gas_used += self.analyze_view_pure(other, result, branch_limit, depth + 1);
        }
        gas_used
    }

    pub(crate) fn function(&self, selector: &Selector, entry: usize) -> StateMutability {
        const GAS_LIMIT: u32 = 500_000;

        let calldata = CallDataImpl {
            selector: *selector,
        };
        // Payability depends on how CALLVALUE is used, not just its presence.
        let (is_payable, gas_used) =
            analyze_payable(Vm::new(self.code, &calldata), GAS_LIMIT / 2, 1);
        if is_payable {
            return StateMutability::Payable;
        }

        let effect = self.decision(entry).unwrap_or_else(|| {
            let mut vm = Vm::new(self.code, &calldata);
            let mut result = Effect::Pure;
            let remaining = GAS_LIMIT - gas_used;
            if let Some(gas) = execute_until_function_start(&mut vm, entry, remaining) {
                self.analyze_view_pure(vm, &mut result, remaining - gas, 0);
            }
            result
        });
        match effect {
            Effect::Pure => StateMutability::Pure,
            Effect::Read => StateMutability::View,
            Effect::Write => StateMutability::NonPayable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContractInfoArgs, contract_info, control_flow_graph::basic_blocks};
    use alloy_primitives::hex;

    fn analyze(code: &[u8]) -> MutabilityAnalysis<'_> {
        MutabilityAnalysis::new(code, basic_blocks(code).values())
    }

    #[test]
    fn terminal_blocks_use_instructions_not_push_data() {
        // The PUSH4 embeds SSTORE, SLOAD, JUMPDEST and JUMPI. The instructions
        // after STOP are unreachable until the next real JUMPDEST.
        let code = hex!("6355545b5700555b5f545f80fd5b5f80555f80f3");
        let analysis = analyze(&code);
        assert_eq!(analysis.decision(0), Some(Effect::Pure));
        assert_eq!(analysis.decision(3), None);
        assert_eq!(analysis.decision(7), Some(Effect::Read));
        assert_eq!(analysis.decision(13), Some(Effect::Write));
    }

    #[test]
    fn static_loop_inherits_effects_from_its_exit() {
        // Nonempty calldata takes the back edge to PC 0. The exit writes.
        let code = [
            op::JUMPDEST,
            op::CALLDATASIZE,
            op::PUSH1,
            0,
            op::JUMPI,
            op::PUSH0,
            op::DUP1,
            op::SSTORE,
            op::STOP,
        ];
        let analysis = analyze(&code);
        assert_eq!(analysis.decision(0), Some(Effect::Write));
        assert_eq!(analysis.decision(5), Some(Effect::Write));
    }

    #[test]
    fn unresolved_return_needs_vm_unless_another_path_writes() {
        // Branch to 7, or jump to the address left on the stack.
        let mut code = hex!("600c33600757565b5f8055005b00");
        assert_eq!(analyze(&code).decision(0), Some(Effect::Write));
        code[10] = op::SLOAD;
        let analysis = analyze(&code);
        assert_eq!(analysis.decision(0), None);
        assert_eq!(analysis.decision(6), None);
        assert_eq!(analysis.decision(7), Some(Effect::Read));
    }

    #[test]
    fn terminal_branch_does_not_consume_the_other_branches_stack() {
        // One arm reverts. The other needs the saved jump destination (0x0c)
        // from before JUMPI to reach a write. Exercise both VM branch orders.
        let mut code = hex!("600c33600757565b5f80fd005b5f805500");
        let calldata = CallDataImpl { selector: [0; 4] };
        for condition in [op::CALLER, op::CALLDATASIZE] {
            code[2] = condition;
            let analysis = analyze(&code);
            assert_eq!(analysis.decision(0), None);
            let mut effect = Effect::Pure;
            analysis.analyze_view_pure(Vm::new(&code, &calldata), &mut effect, 50, 0);
            assert_eq!(effect, Effect::Write);
        }
    }

    #[test]
    fn invalid_jumps_and_truncated_push_are_not_terminal_decisions() {
        for code in [&hex!("601156")[..], &hex!("5f60115700"), &hex!("5b61ff")] {
            assert_eq!(analyze(code).decision(0), None);
        }
    }

    #[test]
    fn payable_probe_precedes_static_effects() {
        // Supply the entry directly so the VM cannot replay a selector dispatch.
        // The CALLVALUE guard rejects payment before the terminal SSTORE.
        let mut code = hex!("34156008575f80fd5b5f805500");
        let selector = hex!("11223344");
        let analysis = analyze(&code);
        assert_eq!(analysis.decision(8), Some(Effect::Write));
        assert_eq!(analysis.function(&selector, 8), StateMutability::NonPayable);
        code[0] = op::PUSH0;
        assert_eq!(
            analyze(&code).function(&selector, 8),
            StateMutability::Payable
        );
    }

    #[test]
    fn vm_resolves_dynamic_jump_without_requesting_block_output() {
        // DUP1 before JUMP hides the destination (0x1e) from the splitter.
        let code = hex!("34156008575f80fd5b5f3560e01c631122334414601857005b601e8056005b5f805500");
        assert_eq!(analyze(&code).decision(0x18), None);
        let args = || ContractInfoArgs::new(&code).with_state_mutability();
        let info = contract_info(args());
        assert!(info.basic_blocks.is_none());
        assert!(info.control_flow_graph.is_none());
        let both = contract_info(args().with_basic_blocks());
        assert_eq!(
            both.basic_blocks,
            contract_info(ContractInfoArgs::new(&code).with_basic_blocks()).basic_blocks
        );
        for result in [info, both] {
            let functions = result.functions.unwrap();
            assert_eq!(functions.len(), 1);
            assert_eq!(
                functions[0].state_mutability,
                Some(StateMutability::NonPayable)
            );
        }
    }
}
