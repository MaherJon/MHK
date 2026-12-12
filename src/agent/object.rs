//! agent 对象：状态机、寄存器组、邮箱与执行统计。
//!
//! 一个 agent 是**内核态**的可调度执行单元：它拥有一段定长字节码、一组
//! 通用寄存器、一个收件邮箱，生命周期由 [`AgentState`] 描述。与线程的
//! 区别在于没有内核栈、没有地址空间——它的「现场」就是 pc + 寄存器 +
//! 邮箱，因此可以被内核在任何指令边界上挂起、迁移或销毁，代价只有几十
//! 字节的内存拷贝。
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::agent::vm::REGS;

/// 邮箱容量（条）。
///
/// 有界是刻意的：agent 之间是异步消息关系，没有背压的无限队列会把
/// 内核堆变成对方的垃圾桶。满了就丢弃并计入 `dropped` 统计。
pub const MAILBOX_CAP: usize = 32;

/// agent 标识（内核内单调递增，永不复用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AgentId(pub u64);

/// agent 生命周期状态。
///
/// ```text
/// Created --start--> Ready --dispatch--> Running -- +
///                      ^                   |         |
///                      |                   |         +--quantum--> Ready
///                      |                   |         +--yield----> Ready
///                      |                   |         +--recv/sleep-> Blocked
///                      |                   |         +--halt-----> Terminated
///                      |                   |
///                      +----resume--------- Suspended <--suspend-- (Ready/Blocked)
///                                          Blocked --send--> Ready
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    /// 已创建但未启动。
    Created,
    /// 在 agent 就绪队列中等待调度。
    Ready,
    /// 正在执行（只有一个 agent 处于该状态）。
    Running,
    /// 等待邮箱消息或定时到期。
    Blocked,
    /// 被显式挂起，只能由 `resume` 回到就绪。
    Suspended,
    /// 已结束（halt/故障/被杀），等待回收。
    Terminated,
}

impl AgentState {
    /// 状态的稳定短名（日志与 `agents` 列表使用）。
    pub const fn as_str(self) -> &'static str {
        match self {
            AgentState::Created => "created",
            AgentState::Ready => "ready",
            AgentState::Running => "running",
            AgentState::Blocked => "blocked",
            AgentState::Suspended => "suspended",
            AgentState::Terminated => "terminated",
        }
    }
}

/// 阻塞原因：决定「谁能让它重新就绪」以及恢复时 pc 如何走。
///
/// 这一点必须显式记录：`RECV` 在邮箱为空时**不推进** pc（唤醒后重放同
/// 一条指令），而 `SLEEP` 在登记截止节拍时就已经消费掉该指令；若把两者
/// 混为一谈，睡眠中的 agent 被消息唤醒后会再次进入睡眠，永远醒不来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    /// 等待邮箱消息。
    Mailbox,
    /// 定时睡眠未到期。
    Sleep,
}

/// 一个内核态 agent。
pub struct Agent {
    pub id: AgentId,
    pub name: &'static str,
    pub state: AgentState,
    /// 通用寄存器（r0 同时是退出码）。
    pub regs: [u64; REGS],
    /// 下一条要执行的指令序号。
    pub pc: usize,
    /// 定长字节码（每个 `u64` 一条指令，编码见 [`crate::agent::vm`]）。
    pub program: Vec<u64>,
    /// 收件邮箱。
    pub mailbox: VecDeque<u64>,
    /// 阻塞原因（仅 `Blocked` 状态有效）。
    pub block: Option<BlockKind>,
    /// 定时唤醒的截止节拍（`Blocked` 且非邮箱等待时有效）。
    pub wake_at: Option<u64>,
    /// 累计执行的指令数。
    pub executed: u64,
    /// 累计 `emit` 次数（诊断用）。
    pub emits: u64,
    /// 退出码；`None` 表示尚未结束。
    pub exit: Option<u64>,
    /// 创建时刻的时钟节拍。
    pub created_at: u64,
}

impl Agent {
    /// 用一段字节码创建 agent（状态 [`AgentState::Created`]）。
    pub fn new(id: AgentId, name: &'static str, program: Vec<u64>) -> Self {
        Agent {
            id,
            name,
            state: AgentState::Created,
            regs: [0; REGS],
            pc: 0,
            program,
            mailbox: VecDeque::new(),
            block: None,
            wake_at: None,
            executed: 0,
            emits: 0,
            exit: None,
            created_at: crate::task::scheduler::ticks(),
        }
    }

    /// 指令条数。
    pub fn insn_count(&self) -> usize {
        self.program.len()
    }

    /// 邮箱积压条数。
    pub fn mailbox_len(&self) -> usize {
        self.mailbox.len()
    }
}
