//! agent 字节码：定长指令编码与执行引擎。
//!
//! 为什么是「定长 + 定长寄存器组」：agent 的现场必须能被**拷贝与快照**，
//! 才能在内核里做挂起/恢复/统计而不用为每个 agent 分配栈。一条指令固定
//! 8 字节，一条程序最多 [`MAX_INSNS`] 条，解析不需要查表也不需要验证。
//!
//! ```text
//! bit  0..8   op    操作码（[`Op`]）
//! bit  8..16  a     目标寄存器（0..REGS，越界按取模处理，不会 panic）
//! bit 16..24  b     源寄存器
//! bit 32..64  imm   立即数 / 跳转目标（指令序号）
//! ```
use crate::agent::object::{Agent, AgentId, BlockKind, MAILBOX_CAP};
use crate::agent::sched;
use crate::task::scheduler;

/// 寄存器数量。
pub const REGS: usize = 8;
/// 单条程序的指令上限（限制单次 `spawn` 占用的内核内存）。
pub const MAX_INSNS: usize = 256;

/// 操作码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    /// 空操作。
    Nop = 0,
    /// `r[a] = imm`
    Movi = 1,
    /// `r[a] = r[b]`
    Mov = 2,
    /// `r[a] += r[b]`
    Add = 3,
    /// `r[a] -= r[b]`
    Sub = 4,
    /// `r[a] *= r[b]`
    Mul = 5,
    /// `r[a] &= r[b]`
    And = 6,
    /// `r[a] |= r[b]`
    Or = 7,
    /// `r[a] ^= r[b]`
    Xor = 8,
    /// `r[a] <<= r[b] & 63`
    Shl = 9,
    /// `r[a] >>= r[b] & 63`
    Shr = 10,
    /// `pc = imm`
    Jmp = 11,
    /// `if r[a] == 0 { pc = imm }`
    Jz = 12,
    /// `if r[a] != 0 { pc = imm }`
    Jnz = 13,
    /// 把 `r[a]` 以十进制输出到控制台。
    Emit = 14,
    /// 把 `r[a]` 发给 agent `imm`（内核邮箱投递）。
    Send = 15,
    /// `r[a] = mailbox.pop()`；邮箱为空则阻塞。
    Recv = 16,
    /// 主动让出，回到 agent 就绪队列。
    Yield = 17,
    /// 睡眠 `imm` 个时钟节拍（`imm == 0` 等价 `Yield`）。
    Sleep = 18,
    /// 结束 agent，退出码取 `r0`。
    Halt = 19,
}

impl Op {
    /// 从原始字节还原操作码（未知值返回 `None` -> 非法指令故障）。
    pub const fn from_u8(value: u8) -> Option<Op> {
        Some(match value {
            0 => Op::Nop,
            1 => Op::Movi,
            2 => Op::Mov,
            3 => Op::Add,
            4 => Op::Sub,
            5 => Op::Mul,
            6 => Op::And,
            7 => Op::Or,
            8 => Op::Xor,
            9 => Op::Shl,
            10 => Op::Shr,
            11 => Op::Jmp,
            12 => Op::Jz,
            13 => Op::Jnz,
            14 => Op::Emit,
            15 => Op::Send,
            16 => Op::Recv,
            17 => Op::Yield,
            18 => Op::Sleep,
            19 => Op::Halt,
            _ => return None,
        })
    }
}

/// 一条已解码的指令。
#[derive(Debug, Clone, Copy)]
pub struct Insn {
    pub op: Op,
    pub a: u8,
    pub b: u8,
    pub imm: u32,
}

/// 编码一条指令字。
pub const fn encode(op: Op, a: u8, b: u8, imm: u32) -> u64 {
    (op as u64) | ((a as u64) << 8) | ((b as u64) << 16) | ((imm as u64) << 32)
}

/// 解码一条指令字；操作码非法返回 `None`。
pub const fn decode(word: u64) -> Option<Insn> {
    let Some(op) = Op::from_u8((word & 0xFF) as u8) else {
        return None;
    };
    Some(Insn {
        op,
        a: ((word >> 8) & 0xFF) as u8,
        b: ((word >> 16) & 0xFF) as u8,
        imm: (word >> 32) as u32,
    })
}

/// 一次调度量子的执行结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 时间片用完，仍可运行。
    Quantum,
    /// 主动让出。
    Yield,
    /// 等待事件：邮箱为空，或定时睡眠未到期。
    Blocked,
    /// 正常结束（退出码）。
    Halted(u64),
    /// 非法指令 / pc 越界等故障（agent 被终止）。
    Fault(&'static str),
}

/// 执行至多 `budget` 条指令。
///
/// 返回时 `agent.pc` 必然停在「下一条要执行的指令」上：阻塞类指令
/// （`recv`/`sleep`）不推进 pc，恢复后重新执行同一条，因此阻塞语义是
/// 精确的「指令级重放」，不需要额外的等待状态。
pub fn run_quantum(agent: &mut Agent, budget: usize) -> Outcome {
    for _ in 0..budget {
        let pc = agent.pc;
        let Some(word) = agent.program.get(pc).copied() else {
            return Outcome::Fault("pc out of program");
        };
        let Some(insn) = decode(word) else {
            return Outcome::Fault("illegal instruction");
        };
        // 寄存器下标越界按取模处理：宁可执行错也不让内核 panic
        let a = insn.a as usize % REGS;
        let b = insn.b as usize % REGS;
        agent.executed += 1;

        match insn.op {
            Op::Nop => agent.pc = pc + 1,
            Op::Movi => {
                agent.regs[a] = insn.imm as u64;
                agent.pc = pc + 1;
            }
            Op::Mov => {
                agent.regs[a] = agent.regs[b];
                agent.pc = pc + 1;
            }
            Op::Add => {
                agent.regs[a] = agent.regs[a].wrapping_add(agent.regs[b]);
                agent.pc = pc + 1;
            }
            Op::Sub => {
                agent.regs[a] = agent.regs[a].wrapping_sub(agent.regs[b]);
                agent.pc = pc + 1;
            }
            Op::Mul => {
                agent.regs[a] = agent.regs[a].wrapping_mul(agent.regs[b]);
                agent.pc = pc + 1;
            }
            Op::And => {
                agent.regs[a] &= agent.regs[b];
                agent.pc = pc + 1;
            }
            Op::Or => {
                agent.regs[a] |= agent.regs[b];
                agent.pc = pc + 1;
            }
            Op::Xor => {
                agent.regs[a] ^= agent.regs[b];
                agent.pc = pc + 1;
            }
            Op::Shl => {
                agent.regs[a] <<= agent.regs[b] & 63;
                agent.pc = pc + 1;
            }
            Op::Shr => {
                agent.regs[a] >>= agent.regs[b] & 63;
                agent.pc = pc + 1;
            }
            Op::Jmp => agent.pc = insn.imm as usize,
            Op::Jz => {
                agent.pc = if agent.regs[a] == 0 {
                    insn.imm as usize
                } else {
                    pc + 1
                };
            }
            Op::Jnz => {
                agent.pc = if agent.regs[a] != 0 {
                    insn.imm as usize
                } else {
                    pc + 1
                };
            }
            Op::Emit => {
                agent.emits += 1;
                log::info!(
                    "[agent] {}#{} emit {}",
                    agent.name,
                    agent.id.0,
                    agent.regs[a]
                );
                agent.pc = pc + 1;
            }
            Op::Send => {
                let value = agent.regs[a];
                let target = AgentId(insn.imm as u64);
                if target == agent.id {
                    // 自投递：本 agent 正在执行，注册表里暂时没有它，直接入本地邮箱
                    if agent.mailbox.len() < MAILBOX_CAP {
                        agent.mailbox.push_back(value);
                    }
                } else {
                    sched::send(target, value);
                }
                agent.pc = pc + 1;
            }
            Op::Recv => match agent.mailbox.pop_front() {
                Some(value) => {
                    agent.regs[a] = value;
                    agent.pc = pc + 1;
                }
                // 不推进 pc：唤醒后重放这条指令，消息才算真正取走
                None => {
                    agent.block = Some(BlockKind::Mailbox);
                    return Outcome::Blocked;
                }
            },
            Op::Yield => return Outcome::Yield,
            Op::Sleep => {
                if insn.imm == 0 {
                    return Outcome::Yield;
                }
                // 睡眠在登记截止节拍时就已消费：推进 pc，唤醒后从下一条继续，
                // 否则恢复时会重新登记睡眠、永远醒不来
                agent.pc = pc + 1;
                agent.block = Some(BlockKind::Sleep);
                agent.wake_at = Some(scheduler::ticks() + insn.imm as u64);
                return Outcome::Blocked;
            }
            Op::Halt => return Outcome::Halted(agent.regs[0]),
        }
    }
    Outcome::Quantum
}
