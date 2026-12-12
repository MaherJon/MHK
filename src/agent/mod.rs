//! 内核态 agent 运行时：把 agent 的调度、生命周期、指令执行与状态维护
//! 全部放进内核，不依赖任何用户态组件。
//!
//! | 关注点 | 落地模块 |
//! |---|---|
//! | agent 对象 / 状态机 / 寄存器 / 邮箱 | [`object`] |
//! | 定长字节码与执行引擎 | [`vm`] |
//! | 就绪队列、邮箱投递、生命周期、运行器线程 | [`sched`] |
//! | 纯内核演示与驱动线程 | [`demo`] |
//!
//! 设计取舍：
//! - **为什么不直接用线程**：线程的现场是栈，挂起/迁移/统计都要动栈帧；
//!   agent 的现场是 `pc + 8 个寄存器 + 邮箱`，天然可快照、可计数、可被
//!   内核在任意指令边界接管，这正是「内核态 agent」相对「用户态进程」
//!   的价值所在。
//! - **为什么执行在运行器线程里**：一个 agent 时间片只有几十条指令，
//!   用独立线程承载所有 agent 的调度，切换成本是「一次函数返回」而不是
//!   一次上下文切换；同时它作为普通内核线程参与抢占式轮转，不会饿死
//!   用户态服务。
//! - **为什么有界**：程序 256 条指令、邮箱 32 条、最多 64 个 agent。
//!   内核里没有不可控的内存增长来源，OOM 不会变成攻击面。
#[cfg(feature = "bench")]
pub mod bench;
pub mod demo;
pub mod object;
pub mod sched;
pub mod vm;

use alloc::string::String;

pub use object::{AgentId, AgentState};
pub use sched::{Entry, Stats};

/// 初始化 agent 运行时：内核态自检 -> 启动运行器线程。
///
/// 自检完全在内核里完成（创建/启动/挂起/恢复/杀死/回收/有界邮箱），
/// 因此「内核态能力是否完整」在启动的那一刻就有确定性结论。
pub fn init() {
    log::info!(
        "agent runtime: kernel-space scheduler (quantum {} instructions, {} registers, mailbox cap {}, max {} instructions/program)",
        sched::QUANTUM,
        vm::REGS,
        object::MAILBOX_CAP,
        vm::MAX_INSNS
    );
    selftest();
    sched::reap();
    sched::reset_stats();
    crate::task::scheduler::spawn("agent-runner", sched::runner);
    log::info!("[agent] runtime ready (kernel-space, no userspace dependency)");
}

/// 内核态自检：只依赖 agent 子系统自身，不启动任何用户程序。
fn selftest() {
    let mut passed = 0u32;
    let mut total = 0u32;
    let mut check = |ok: bool, what: &'static str| {
        total += 1;
        if ok {
            passed += 1;
            log::info!("[agent] selftest: {what} ... ok");
        } else {
            log::error!("[agent] selftest: {what} ... FAILED");
        }
    };

    let probe = sched::spawn(
        "probe",
        alloc::vec![
            vm::encode(vm::Op::Movi, 0, 0, 7),
            vm::encode(vm::Op::Halt, 0, 0, 0),
        ],
    )
    .expect("agent selftest: spawn probe");
    check(
        sched::state_of(probe) == Some(AgentState::Created),
        "spawn -> created",
    );

    check(sched::start(probe), "start");
    check(
        sched::state_of(probe) == Some(AgentState::Ready),
        "start -> ready",
    );

    check(sched::suspend(probe), "suspend");
    check(
        sched::state_of(probe) == Some(AgentState::Suspended),
        "suspend -> suspended",
    );

    check(sched::resume(probe), "resume");
    check(
        sched::state_of(probe) == Some(AgentState::Ready),
        "resume -> ready",
    );

    // 邮箱有界：多于容量的消息被丢弃并计数
    let sink = sched::spawn("sink", alloc::vec![vm::encode(vm::Op::Halt, 0, 0, 0)])
        .expect("agent selftest: spawn sink");
    let overflow = 8u64;
    let mut accepted = 0u64;
    for i in 0..(object::MAILBOX_CAP as u64 + overflow) {
        if sched::send(sink, i) {
            accepted += 1;
        }
    }
    check(
        accepted == object::MAILBOX_CAP as u64,
        "mailbox accepts up to capacity",
    );
    check(sched::stats().dropped == overflow, "overflow dropped");

    check(sched::kill(probe), "kill");
    check(
        sched::state_of(probe) == Some(AgentState::Terminated),
        "kill -> terminated",
    );
    check(sched::kill(sink), "kill sink");
    check(sched::reap() == 2, "reap terminated agents");
    check(sched::active() == 0, "registry empty");

    if passed == total {
        log::info!("[agent] selftest: {passed}/{total} checks passed");
    } else {
        log::error!("[agent] selftest: {passed}/{total} checks passed (FAILED)");
    }
}

/// 创建 agent；失败（程序非法或已达上限）返回 `None`。
pub fn spawn(name: &'static str, program: alloc::vec::Vec<u64>) -> Option<AgentId> {
    sched::spawn(name, program)
}

/// 启动 agent。
pub fn start(id: AgentId) -> bool {
    sched::start(id)
}

/// 挂起 agent。
pub fn suspend(id: AgentId) -> bool {
    sched::suspend(id)
}

/// 恢复 agent。
pub fn resume(id: AgentId) -> bool {
    sched::resume(id)
}

/// 终止 agent。
pub fn kill(id: AgentId) -> bool {
    sched::kill(id)
}

/// 回收已终止的 agent。
pub fn reap() -> usize {
    sched::reap()
}

/// 向 agent 投递消息。
pub fn send(target: AgentId, value: u64) -> bool {
    sched::send(target, value)
}

/// 存活 agent 的快照。
pub fn snapshot() -> alloc::vec::Vec<Entry> {
    sched::snapshot()
}

/// 存活（未终止）agent 数。
pub fn active() -> usize {
    sched::active()
}

/// 累计统计。
pub fn stats() -> Stats {
    sched::stats()
}

/// 把 agent 列表写进字符串（`SYS_AGENTS` 的数据源）。
pub fn list_text(out: &mut String) {
    use core::fmt::Write;
    out.push_str("id name state pc insns mbox\n");
    for e in snapshot() {
        // 写入 String 不会失败
        let _ = writeln!(
            out,
            "{} {} {} pc={} insns={} mbox={}",
            e.id,
            e.name,
            e.state.as_str(),
            e.pc,
            e.executed,
            e.mailbox
        );
    }
}
