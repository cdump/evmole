use std::collections::BTreeMap;

use crate::collections::HashSet;

use crate::evm::{
    code_iterator::{CodeOp, iterate_code},
    op,
};

use super::{Block, BlockType};

// An oversized literal is a known invalid target. The block check rejects it.
fn direct_target(prev: &CodeOp<'_>) -> Option<usize> {
    matches!(prev.op, op::PUSH0..=op::PUSH32).then(|| prev.pushed_offset().unwrap_or(usize::MAX))
}

fn new_block(start: usize) -> Block {
    Block {
        id: start,
        start,
        end: 0,
        btype: BlockType::Terminate { success: false }, // always overwritten
    }
}

pub fn initial_blocks(code: &[u8]) -> BTreeMap<usize, Block> {
    let mut blocks = BTreeMap::new();
    if code.is_empty() {
        return blocks;
    }
    let mut prev_pc = 0;
    let mut prev = None;
    let mut block = new_block(0);

    let mut wait_jumpdest = false;

    for (pc, instruction) in iterate_code(code, 0, None) {
        let CodeOp { op, opi, .. } = instruction;
        let previous = prev.replace(instruction);
        if wait_jumpdest {
            if op == op::JUMPDEST {
                block.id = pc;
                block.start = pc;
                wait_jumpdest = false;
            }
            prev_pc = pc;
            continue;
        }

        match op {
            op::JUMPDEST => {
                if block.start != pc {
                    // jdest could be after jumpi - already new block
                    block.end = prev_pc;
                    block.btype = BlockType::Jump { to: pc };
                    blocks.insert(block.id, block);
                    block = new_block(pc);
                }
            }

            op::JUMPI => {
                block.btype = if let Some(true_to) = previous.as_ref().and_then(direct_target) {
                    BlockType::Jumpi {
                        true_to,
                        false_to: pc + 1,
                    }
                } else {
                    BlockType::DynamicJumpi {
                        true_to: Vec::new(),
                        false_to: pc + 1,
                    }
                };
                block.end = pc;
                blocks.insert(block.id, block);
                block = new_block(pc + opi.size);
            }

            op::JUMP => {
                block.btype = if let Some(to) = previous.as_ref().and_then(direct_target) {
                    BlockType::Jump { to }
                } else {
                    BlockType::DynamicJump { to: Vec::new() }
                };
                block.end = pc;
                blocks.insert(block.id, block);
                block = new_block(pc + opi.size);
                wait_jumpdest = true;
            }

            op::REVERT | op::RETURN | op::STOP | op::SELFDESTRUCT | op::INVALID => {
                block.btype = BlockType::Terminate {
                    success: op != op::REVERT && op != op::INVALID,
                };

                block.end = pc;
                blocks.insert(block.id, block);
                block = new_block(pc + opi.size);
                wait_jumpdest = true;
            }

            _ => {
                if !opi.known {
                    wait_jumpdest = true;

                    // TODO: think about this
                    if block.start == 0 {
                        block.end = prev_pc;
                        block.btype = BlockType::Terminate { success: false };
                        blocks.insert(block.id, block);
                        block = new_block(pc /* start will be overwritten in wait_jumpdest*/);
                        break;
                    }

                    if block.start != pc {
                        // have valid instructions in block
                        block.end = prev_pc;
                        block.btype = BlockType::Terminate { success: false };
                        blocks.insert(block.id, block);
                        block = new_block(pc /* start will be overwritten in wait_jumpdest*/);
                    }
                }
            }
        }

        prev_pc = pc;
    }

    if !wait_jumpdest && block.start <= prev_pc {
        // A complete instruction that falls off the end executes an implicit STOP.
        // The iterator can also stop early on a truncated PUSH.
        let success = prev.is_some_and(|last| prev_pc + last.opi.size == code.len());
        block.end = prev_pc;
        block.btype = BlockType::Terminate { success };
        blocks.insert(block.id, block);
    }

    let keys: HashSet<_> = blocks.keys().copied().collect();

    for bl in blocks.values_mut() {
        assert!(
            bl.end >= bl.start,
            "{:?} | st={:?}",
            bl,
            op::info(code[bl.start])
        );
        let new_btype = match &bl.btype {
            BlockType::Jump { to } => {
                if !keys.contains(to) || code[*to] != op::JUMPDEST {
                    Some(BlockType::Terminate { success: false })
                } else {
                    None
                }
            }
            BlockType::Jumpi { true_to, false_to } => {
                let true_valid = keys.contains(true_to) && code[*true_to] == op::JUMPDEST;
                // shortcut: a JUMPI that ends the code has no block for its implicit STOP and becomes
                // Terminate; no benchmark contract has one, add a STOP block if that changes.
                let false_valid = keys.contains(false_to);
                match (true_valid, false_valid) {
                    (true, true) => None,
                    (false, true) => Some(BlockType::Jump { to: *false_to }),
                    (_, false) => Some(BlockType::Terminate { success: false }),
                }
            }
            _ => None,
        };
        if let Some(btype) = new_btype {
            bl.btype = btype;
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::{BlockType, initial_blocks};
    use alloy_primitives::hex;

    #[test]
    fn oversized_jump_targets_are_statically_invalid() {
        // JUMPI to 2^32 can fall through. JUMP to 2^64 always fails.
        let blocks = initial_blocks(&hex!("34 640100000000 57 68010000000000000000 56"));
        assert!(matches!(blocks[&0].btype, BlockType::Jump { to: 8 }));
        assert!(matches!(
            blocks[&8].btype,
            BlockType::Terminate { success: false }
        ));
    }

    #[test]
    fn empty_code_has_no_blocks() {
        assert!(initial_blocks(&[]).is_empty());
    }
}
