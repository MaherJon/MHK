//! 内核态 agent 调度器：就绪队列、邮箱投递与生命周期管理。
//!
//! 调度模型与线程调度器刻意不同：agent 没有栈，执行是**协作式**的——
//! 运行器线程（`agent-runner`）每次取出一个就绪 agent，执行一个时间片
//! （[`QUANTUM`] 条指令）就把它放回队尾。这样 agent 的一切状态变更都
//! 发生在指令边界上，内核可以随时快照或销毁它，不需要保存/恢复栈帧。
//!
//! 并发纪律（单核 + ticket 自旋锁）：
//! - 注册表所有临界区用 `lock_irqsave`，与调度器/日志同一条纪律；
//! - **执行量子时不持注册表锁**：agent 被临时从表里取出（`running` 记
//!   录其 id），期间到达的消息先进 `deferred`，量子结束后再投递——否则
//!   agent 里的 `emit`（要拿控制台锁）就会与注册表锁形成嵌套；
//! - 加锁顺序固定为「注册表 -> 等待队列 -> 调度器」，唤醒运行器的动作
//!   一律放在注册表锁**之后**，避免反向嵌套；
//! - 日志一律在锁外输出：`log_line` 在 IF=0 时走 `try_lock`，持注册表锁
//!   打日志可能被丢弃。
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::agent::object::{Agent, AgentId, AgentState, BlockKind, MAILBOX_CAP};
use crate::agent::vm::{self, MAX_INSNS};
use crate::sync::spinlock::SpinLock;
use crate::sync::waitqueue::WaitQueue;
use crate::task::scheduler;

/// 一个调度时间片执行的指令条数。
pub const QUANTUM: usize = 32;
/// 同时存活的 agent 上限。
const MAX_AGENTS: usize = 64;
/// 运行器每执行多少个时间片主动让出一次 CPU（避免饿死用户态进程）。
const YIELD_EVERY: u64 = 8;

/// 运行时累计统计（单调递增，供日志/基准使用）。
#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    /// 创建过的 agent 总数。
    pub spawned: u64,
    /// 回收的已终止 agent 数。
    pub reclaimed: u64,
    /// 调度次数（每次执行一个时间片记一次）。
    pub dispatches: u64,
    /// 累计执行的指令数。
    pub instructions: u64,
    /// 累计投递的消息数（含被丢弃的）。
    pub messages: u64,
    /// 因邮箱满/目标不存在而丢弃的消息数。
    pub dropped: u64,
    /// 正常结束的 agent 数。
    pub halts: u64,
    /// 因非法指令等故障终止的 agent 数。
    pub faults: u64,
}

/// 执行中收到的生命周期请求（无法直接改表，量子结束后生效）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Suspend,
    Kill,
}

/// agent 调度器状态。
struct Registry {
    agents: Vec<Agent>,
    ready: VecDeque<AgentId>,
    /// 目标正在 CPU 上执行时到达的消息（表里暂时没有它）。
    deferred: Vec<(AgentId, u64)>,
    /// 正在执行的 agent。
    running: Option<AgentId>,
    /// 正在执行的 agent 的对外快照（保证列表里不会“凭空少一个”）。
    running_view: Option<Entry>,
    /// 执行期间收到的挂起/终止请求。
    pending: Vec<(AgentId, Pending)>,
    next_id: u64,
    stats: Stats,
}

static REGISTRY: SpinLock<Registry> = SpinLock::new(Registry {
    agents: Vec::new(),
    ready: VecDeque::new(),
    deferred: Vec::new(),
    running: None,
    running_view: None,
    pending: Vec::new(),
    next_id: 1,
    stats: Stats {
        spawned: 0,
        reclaimed: 0,
        dispatches: 0,
        instructions: 0,
        messages: 0,
        dropped: 0,
        halts: 0,
        faults: 0,
    },
});

/// 运行器线程的等待队列：有 agent 变为可运行时唤醒它。
static RUNNER_WAIT: WaitQueue = WaitQueue::new();

/// 创建 agent（状态 `Created`，不参与调度）。
///
/// 返回 `None` 表示程序为空/超长，或存活 agent 已达上限。
pub fn spawn(name: &'static str, program: Vec<u64>) -> Option<AgentId> {
    if program.is_empty() || program.len() > MAX_INSNS {
        log::warn!(
            "[agent] spawn `{name}` rejected: program must have 1..={MAX_INSNS} instructions (got {})",
            program.len()
        );
        return None;
    }
    let insns = program.len();
    // Agent 的构造（含程序 Vec）放在锁外：堆锁与注册表锁不嵌套
    let mut agent = Agent::new(AgentId(0), name, program);
    let id = {
        let mut s = REGISTRY.lock_irqsave();
        if s.agents.len() >= MAX_AGENTS {
            log::warn!("[agent] spawn `{name}` rejected: {MAX_AGENTS} agents already live");
            return None;
        }
        let id = AgentId(s.next_id);
        s.next_id += 1;
        agent.id = id;
        agent.created_at = scheduler::ticks();
        s.agents.push(agent);
        s.stats.spawned += 1;
        id
    };
    log::info!(
        "[agent] spawned `{name}` (id {}, {insns} instructions, state created)",
        id.0
    );
    Some(id)
}

/// 启动 agent：`Created` / `Suspended` -> `Ready`。
pub fn start(id: AgentId) -> bool {
    let changed = {
        let mut s = REGISTRY.lock_irqsave();
        let Some(pos) = s.agents.iter().position(|a| a.id == id) else {
            return false;
        };
        match s.agents[pos].state {
            AgentState::Created | AgentState::Suspended => {
                s.agents[pos].state = AgentState::Ready;
                s.ready.push_back(id);
                true
            }
            _ => false,
        }
    };
    if changed {
        wake_runner();
        log::info!("[agent] {}#{} started (state ready)", name_of(id), id.0);
    }
    changed
}

/// 挂起 agent：`Created` / `Ready` / `Blocked` -> `Suspended`。
///
/// 对正在执行的 agent，挂起在**下一个调度点**生效（见 [`put_back`]）。
pub fn suspend(id: AgentId) -> bool {
    let changed = {
        let mut s = REGISTRY.lock_irqsave();
        if s.running == Some(id) {
            s.pending.push((id, Pending::Suspend));
            true
        } else {
            let Some(pos) = s.agents.iter().position(|a| a.id == id) else {
                return false;
            };
            match s.agents[pos].state {
                AgentState::Created | AgentState::Ready | AgentState::Blocked => {
                    s.agents[pos].state = AgentState::Suspended;
                    s.agents[pos].block = None;
                    s.agents[pos].wake_at = None;
                    s.ready.retain(|&x| x != id);
                    true
                }
                _ => false,
            }
        }
    };
    if changed {
        log::info!("[agent] {}#{} suspended", name_of(id), id.0);
    }
    changed
}

/// 恢复被挂起的 agent：`Suspended` -> `Ready`。
pub fn resume(id: AgentId) -> bool {
    let changed = {
        let mut s = REGISTRY.lock_irqsave();
        let Some(pos) = s.agents.iter().position(|a| a.id == id) else {
            return false;
        };
        if s.agents[pos].state != AgentState::Suspended {
            return false;
        }
        s.agents[pos].state = AgentState::Ready;
        s.ready.push_back(id);
        true
    };
    if changed {
        wake_runner();
        log::info!("[agent] {}#{} resumed (state ready)", name_of(id), id.0);
    }
    changed
}

/// 终止 agent（幂等）。正在执行的 agent 在量子结束后终止。
pub fn kill(id: AgentId) -> bool {
    let changed = {
        let mut s = REGISTRY.lock_irqsave();
        if s.running == Some(id) {
            s.pending.push((id, Pending::Kill));
            true
        } else {
            let Some(pos) = s.agents.iter().position(|a| a.id == id) else {
                return false;
            };
            if s.agents[pos].state == AgentState::Terminated {
                return false;
            }
            s.agents[pos].state = AgentState::Terminated;
            s.agents[pos].exit = Some(u64::MAX);
            s.agents[pos].block = None;
            s.agents[pos].wake_at = None;
            s.ready.retain(|&x| x != id);
            true
        }
    };
    if changed {
        log::info!("[agent] {}#{} killed", name_of(id), id.0);
    }
    changed
}

/// 回收所有 `Terminated` 的 agent，返回回收数量。
///
/// `Agent`（以及它持有的程序 `Vec`）的释放在注册表锁**之外**：释放会取
/// 堆锁，若在关中断持注册表锁时释放，而堆锁恰被已抢占的线程持有，
/// 单核会永久自旋。
pub fn reap() -> usize {
    let (reclaimed, live, dropped) = {
        let mut s = REGISTRY.lock_irqsave();
        let all = core::mem::take(&mut s.agents);
        let mut kept: Vec<Agent> = Vec::with_capacity(all.len());
        let mut dropped: Vec<Agent> = Vec::new();
        for agent in all {
            if agent.state == AgentState::Terminated {
                dropped.push(agent);
            } else {
                kept.push(agent);
            }
        }
        s.agents = kept;
        let reclaimed = dropped.len() as u64;
        s.stats.reclaimed += reclaimed;
        (reclaimed, s.agents.len(), dropped)
    };
    drop(dropped); // 锁外释放
    if reclaimed > 0 {
        log::info!("[agent] reaped {reclaimed} terminated agent(s), {live} live");
    }
    reclaimed as usize
}

/// 向 agent 投递一条消息。
///
/// 目标处于 `Blocked`（等邮箱）时立即转为 `Ready` 并唤醒运行器；目标
/// 不存在（已回收）时丢弃并计数。
pub fn send(target: AgentId, value: u64) -> bool {
    let mut wake = false;
    let accepted = {
        let mut s = REGISTRY.lock_irqsave();
        s.stats.messages += 1;
        if s.running == Some(target) {
            // 正在执行：量子结束后由 put_back 投递进邮箱
            s.deferred.push((target, value));
            true
        } else if let Some(pos) = s.agents.iter().position(|a| a.id == target) {
            if s.agents[pos].mailbox.len() >= MAILBOX_CAP {
                s.stats.dropped += 1;
                false
            } else {
                s.agents[pos].mailbox.push_back(value);
                // 只有「等邮箱」的 agent 会被消息提前唤醒；
                // 睡眠中的 agent 不受消息影响，截止节拍到了才回到就绪队列
                if s.agents[pos].state == AgentState::Blocked
                    && s.agents[pos].block == Some(BlockKind::Mailbox)
                {
                    s.agents[pos].state = AgentState::Ready;
                    s.agents[pos].block = None;
                    s.ready.push_back(target);
                    wake = true;
                }
                true
            }
        } else {
            s.stats.dropped += 1;
            false
        }
    };
    if wake {
        wake_runner();
    }
    accepted
}

/// agent 当前状态（不存在返回 `None`）。
pub fn state_of(id: AgentId) -> Option<AgentState> {
    let s = REGISTRY.lock_irqsave();
    if s.running == Some(id) {
        return Some(AgentState::Running);
    }
    s.agents.iter().find(|a| a.id == id).map(|a| a.state)
}

/// 一个 agent 的状态快照（供 `agents` 列表与诊断使用）。
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub id: u64,
    pub name: &'static str,
    pub state: AgentState,
    pub pc: usize,
    pub executed: u64,
    pub mailbox: usize,
}

/// 全部存活 agent 的快照（按 id 升序）。
///
/// 正在执行的 agent 用取出时登记的快照补齐（pc/指令数可能落后一个量子），
/// 因此列表不会因为「恰好被调度」而少一行。
pub fn snapshot() -> Vec<Entry> {
    let mut out = {
        let s = REGISTRY.lock_irqsave();
        let mut out: Vec<Entry> = s
            .agents
            .iter()
            .map(|a| Entry {
                id: a.id.0,
                name: a.name,
                state: a.state,
                pc: a.pc,
                executed: a.executed,
                mailbox: a.mailbox.len(),
            })
            .collect();
        if let Some(view) = s.running_view {
            out.push(view);
        }
        out
    };
    out.sort_by_key(|e| e.id);
    out
}

/// 存活（未终止）的 agent 数。
pub fn active() -> usize {
    let s = REGISTRY.lock_irqsave();
    let running = usize::from(s.running.is_some());
    running
        + s.agents
            .iter()
            .filter(|a| a.state != AgentState::Terminated)
            .count()
}

/// 累计统计。
pub fn stats() -> Stats {
    REGISTRY.lock_irqsave().stats
}

/// 清零统计（自检结束后调用，让演示指标只包含演示期间的活动）。
pub fn reset_stats() {
    REGISTRY.lock_irqsave().stats = Stats {
        spawned: 0,
        reclaimed: 0,
        dispatches: 0,
        instructions: 0,
        messages: 0,
        dropped: 0,
        halts: 0,
        faults: 0,
    };
}

/// 名字（日志用；agent 不存在时返回 `"?"`）。
fn name_of(id: AgentId) -> &'static str {
    REGISTRY
        .lock_irqsave()
        .agents
        .iter()
        .find(|a| a.id == id)
        .map_or("?", |a| a.name)
}

/// 唤醒运行器（必须在释放注册表锁之后调用，见模块级加锁顺序）。
fn wake_runner() {
    RUNNER_WAIT.wake_all();
}

/// 运行器线程主体：取就绪 agent -> 执行一个量子 -> 放回队列。
pub fn runner() {
    log::info!("[agent] runner thread up (quantum {QUANTUM} instructions)");
    let mut quanta: u64 = 0;
    loop {
        if dispatch() {
            quanta += 1;
            if quanta.is_multiple_of(YIELD_EVERY) {
                // 主动让出：agent 永远就绪时也不会长期霸占 CPU
                scheduler::yield_now();
            }
        } else {
            reap();
            wait_for_work();
        }
    }
}

/// 取出一个就绪 agent 并执行一个量子；没有可运行的 agent 返回 false。
fn dispatch() -> bool {
    loop {
        let taken: Option<Agent> = {
            let mut s = REGISTRY.lock_irqsave();
            let Some(id) = s.ready.pop_front() else {
                return false;
            };
            let Some(pos) = s.agents.iter().position(|a| a.id == id) else {
                // 已被回收的陈旧队项
                continue;
            };
            if s.agents[pos].state != AgentState::Ready {
                // 生命周期 API 已改动状态（挂起/终止），跳过
                continue;
            }
            let mut agent = s.agents.remove(pos);
            agent.state = AgentState::Running;
            s.running = Some(id);
            s.running_view = Some(Entry {
                id: id.0,
                name: agent.name,
                state: AgentState::Running,
                pc: agent.pc,
                executed: agent.executed,
                mailbox: agent.mailbox.len(),
            });
            s.stats.dispatches += 1;
            Some(agent)
        };

        if let Some(mut agent) = taken {
            let before = agent.executed;
            let outcome = vm::run_quantum(&mut agent, QUANTUM);
            put_back(agent, outcome, before);
            return true;
        }
    }
}

/// 量子结束：把 agent 放回注册表并根据结果改写状态。
fn put_back(mut agent: Agent, outcome: vm::Outcome, executed_before: u64) {
    let id = agent.id;
    let name = agent.name;
    let delta = agent.executed - executed_before;
    let now = scheduler::ticks();
    // 日志信息先攒着，出锁后再输出（见模块级纪律）
    let mut halted: Option<(u64, u64)> = None;
    let mut fault: Option<&'static str> = None;

    {
        let mut s = REGISTRY.lock_irqsave();
        s.running = None;
        s.running_view = None;
        s.stats.instructions += delta;

        // 执行期间积压的消息
        let mut i = 0;
        while i < s.deferred.len() {
            if s.deferred[i].0 == id {
                let (_, value) = s.deferred.remove(i);
                if agent.mailbox.len() < MAILBOX_CAP {
                    agent.mailbox.push_back(value);
                } else {
                    s.stats.dropped += 1;
                }
            } else {
                i += 1;
            }
        }

        // 执行期间收到的挂起/终止请求
        let mut requested_suspend = false;
        let mut requested_kill = false;
        let mut keep: Vec<(AgentId, Pending)> = Vec::with_capacity(s.pending.len());
        for (target, op) in core::mem::take(&mut s.pending) {
            if target == id {
                match op {
                    Pending::Suspend => requested_suspend = true,
                    Pending::Kill => requested_kill = true,
                }
            } else {
                keep.push((target, op));
            }
        }
        s.pending = keep;

        agent.state = if requested_kill {
            if agent.exit.is_none() {
                agent.exit = Some(u64::MAX);
            }
            agent.block = None;
            agent.wake_at = None;
            AgentState::Terminated
        } else if requested_suspend {
            agent.block = None;
            agent.wake_at = None;
            AgentState::Suspended
        } else {
            match outcome {
                vm::Outcome::Quantum | vm::Outcome::Yield => {
                    agent.block = None;
                    agent.wake_at = None;
                    AgentState::Ready
                }
                vm::Outcome::Blocked => match agent.block {
                    // 定时睡眠：闹钟到了就直接回就绪队列（pc 已在 VM 里推进）
                    Some(BlockKind::Sleep) => match agent.wake_at {
                        Some(deadline) if deadline > now => AgentState::Blocked,
                        _ => {
                            agent.block = None;
                            agent.wake_at = None;
                            AgentState::Ready
                        }
                    },
                    // 等邮箱：唤醒时邮箱里已经有消息就直接继续，否则继续等
                    _ => {
                        agent.wake_at = None;
                        if agent.mailbox.is_empty() {
                            agent.block = Some(BlockKind::Mailbox);
                            AgentState::Blocked
                        } else {
                            agent.block = None;
                            AgentState::Ready
                        }
                    }
                },
                vm::Outcome::Halted(code) => {
                    agent.exit = Some(code);
                    agent.block = None;
                    agent.wake_at = None;
                    s.stats.halts += 1;
                    halted = Some((code, agent.executed));
                    AgentState::Terminated
                }
                vm::Outcome::Fault(reason) => {
                    agent.exit = Some(u64::MAX);
                    agent.block = None;
                    agent.wake_at = None;
                    s.stats.faults += 1;
                    fault = Some(reason);
                    AgentState::Terminated
                }
            }
        };

        if agent.state == AgentState::Ready {
            s.ready.push_back(id);
        }
        s.agents.push(agent);
    }

    if let Some((code, executed)) = halted {
        log::info!(
            "[agent] {name}#{} halted (code {code}, {executed} instructions)",
            id.0
        );
    }
    if let Some(reason) = fault {
        log::error!("[agent] {name}#{} fault: {reason}", id.0);
    }
}

/// 把到期的定时睡眠者搬回就绪队列。
fn expire_sleepers(s: &mut Registry) {
    let now = scheduler::ticks();
    for i in 0..s.agents.len() {
        if s.agents[i].state == AgentState::Blocked
            && let Some(deadline) = s.agents[i].wake_at
            && deadline <= now
        {
            s.agents[i].wake_at = None;
            s.agents[i].block = None;
            s.agents[i].state = AgentState::Ready;
            let id = s.agents[i].id;
            s.ready.push_back(id);
        }
    }
}

/// 没有就绪 agent 时阻塞运行器，直到有 agent 可运行或睡眠到期。
fn wait_for_work() {
    loop {
        let (ready, deadline) = {
            let mut s = REGISTRY.lock_irqsave();
            expire_sleepers(&mut s);
            let deadline = s
                .agents
                .iter()
                .filter(|a| a.state == AgentState::Blocked)
                .filter_map(|a| a.wake_at)
                .min();
            (!s.ready.is_empty(), deadline)
        };
        if ready {
            return;
        }
        let has_work = || {
            let mut s = REGISTRY.lock_irqsave();
            expire_sleepers(&mut s);
            !s.ready.is_empty()
        };
        match deadline {
            // 有定时睡眠者：睡到最近一个截止节拍，时钟中断负责唤醒
            Some(deadline) => {
                RUNNER_WAIT.wait_until_deadline(deadline, has_work);
            }
            // 全部 agent 都在等邮箱：挂起直到有消息投递
            None => {
                RUNNER_WAIT.wait_until(has_work);
            }
        }
    }
}
