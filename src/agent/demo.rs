//! 内核态 agent 演示：三段纯内核字节码程序 + 一个驱动线程。
//!
//! 这一组演示刻意**不经过**用户态：没有进程、没有 ELF、没有 ramdisk、
//! 没有系统调用，只有内核里的字节码、邮箱和调度器。它要证明的是「agent
//! 能力完整下沉到内核态」——即使一个用户程序都不启动，agent 的全链路
//! （创建 -> 调度 -> 指令执行 -> 消息传递 -> 阻塞/唤醒 -> 结束回收）也
//! 能独立跑完。
//!
//! 三个 agent 分工：
//! - `worker`   ：阻塞等邮箱；收到数值就翻倍，转发给 `collector`；收到 0 退出。
//! - `collector`：收两条消息求和并输出，然后结束（演示正常终止）。
//! - `pulse`    ：定时睡眠后自增，前几次输出；之后静默但继续定时唤醒（不刷屏）。
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::agent::object::{AgentId, AgentState};
use crate::agent::sched;
use crate::agent::vm::{Op, encode};
use crate::task::scheduler;

/// `worker` 的 id（驱动线程在 `Entry::Kernel(fn())` 里无法携带捕获值）。
static WORKER: AtomicU64 = AtomicU64::new(0);
/// `collector` 的 id。
static COLLECTOR: AtomicU64 = AtomicU64::new(0);

/// `pulse` 的输出周期（时钟节拍，18.2Hz 下约 3 秒）。
const PULSE_PERIOD: u32 = 54;
/// `pulse` 启动后输出的次数：只演示前几次，之后静默以免刷屏。
const PULSE_ROUNDS: u32 = 3;

/// 启动演示：创建并启动三个 agent，再派发一个内核驱动线程。
pub fn start() {
    let Some(collector) = sched::spawn("collector", collector_program()) else {
        return;
    };
    let Some(worker) = sched::spawn("worker", worker_program(collector)) else {
        return;
    };
    let Some(pulse) = sched::spawn("pulse", pulse_program()) else {
        return;
    };
    WORKER.store(worker.0, Ordering::Relaxed);
    COLLECTOR.store(collector.0, Ordering::Relaxed);
    sched::start(collector);
    sched::start(worker);
    sched::start(pulse);
    scheduler::spawn("agent-demo", driver);
    log::info!(
        "[agent] demo started (worker#{}, collector#{}, pulse#{})",
        worker.0,
        collector.0,
        pulse.0
    );
}

/// `collector`：累加两条消息后输出并结束。
fn collector_program() -> Vec<u64> {
    vec![
        encode(Op::Movi, 1, 0, 0), // r1 = 0        累加和
        encode(Op::Movi, 2, 0, 2), // r2 = 2        还要收几条
        encode(Op::Movi, 3, 0, 1), // r3 = 1
        encode(Op::Recv, 0, 0, 0), // r0 = 收消息（邮箱空则阻塞）
        encode(Op::Add, 1, 0, 0),  // r1 += r0
        encode(Op::Sub, 2, 3, 0),  // r2 -= r3
        encode(Op::Jnz, 2, 0, 3),  // 没收够 -> 回到第 3 条
        encode(Op::Emit, 1, 0, 0), // 输出和
        encode(Op::Halt, 0, 0, 0), // 结束，退出码 = r0
    ]
}

/// `worker`：翻倍转发；`0` 是关停信号。
fn worker_program(collector: AgentId) -> Vec<u64> {
    vec![
        encode(Op::Movi, 0, 0, 0),                  // r0 = 0
        encode(Op::Recv, 0, 0, 0),                  // r0 = 收消息（阻塞点）
        encode(Op::Jz, 0, 0, 6),                    // r0 == 0 -> 结束
        encode(Op::Add, 0, 0, 0),                   // r0 *= 2
        encode(Op::Send, 0, 0, collector.0 as u32), // 发给 collector
        encode(Op::Jmp, 0, 0, 1),                   // 回到 Recv
        encode(Op::Halt, 0, 0, 0),
    ]
}

/// `pulse`：每 `PULSE_PERIOD` 个节拍自增，前 [`PULSE_ROUNDS`] 次输出；
/// 之后继续定时唤醒但不再打印，避免长期占用控制台。
fn pulse_program() -> Vec<u64> {
    vec![
        encode(Op::Movi, 1, 0, 1),             // r1 = 1
        encode(Op::Movi, 2, 0, PULSE_ROUNDS),  // r2 = 剩余输出次数
        encode(Op::Sleep, 0, 0, PULSE_PERIOD), // 2: 睡一个周期（阻塞点）
        encode(Op::Add, 0, 1, 0),              // r0 += r1
        encode(Op::Emit, 0, 0, 0),             // 输出计数
        encode(Op::Sub, 2, 1, 0),              // r2 -= 1
        encode(Op::Jnz, 2, 0, 2),              // 还有次数 -> 回到睡眠
        encode(Op::Sleep, 0, 0, PULSE_PERIOD), // 7: 静默循环：仍定时唤醒
        encode(Op::Jmp, 0, 0, 7),
    ]
}

/// 驱动线程：喂数据、等结果、关停。
fn driver() {
    let worker = AgentId(WORKER.load(Ordering::Relaxed));
    let collector = AgentId(COLLECTOR.load(Ordering::Relaxed));

    // 先睡两个节拍，让 worker 真正跑到「邮箱为空」的阻塞点，
    // 于是接下来的消息走的是「阻塞 -> 唤醒」而不是「就绪队列里排队」
    sleep_ticks(2);
    sched::send(worker, 3);
    sched::send(worker, 4);

    wait_terminated(collector, 60);
    sched::send(worker, 0); // 关停 worker
    wait_terminated(worker, 60);

    let st = sched::stats();
    log::info!(
        "[agent] demo done: {} dispatches, {} instructions, {} messages ({} dropped), {} halts, {} faults, {} live",
        st.dispatches,
        st.instructions,
        st.messages,
        st.dropped,
        st.halts,
        st.faults,
        sched::active()
    );
}

/// 睡 `ticks` 个时钟节拍（由时钟中断唤醒）。
fn sleep_ticks(ticks: u64) {
    scheduler::sleep_until(scheduler::ticks() + ticks);
    scheduler::block_current();
    scheduler::cancel_sleep();
}

/// 有界等待某个 agent 结束。
///
/// 运行器会在空闲时回收已终止的 agent，因此「查不到」也等于「已结束」。
fn wait_terminated(id: AgentId, max_ticks: u64) -> bool {
    let deadline = scheduler::ticks() + max_ticks;
    loop {
        match sched::state_of(id) {
            Some(AgentState::Terminated) | None => return true,
            _ => {}
        }
        if scheduler::ticks() >= deadline {
            log::warn!(
                "[agent] demo: timeout waiting for agent#{} (state {:?})",
                id.0,
                sched::state_of(id)
            );
            return false;
        }
        sleep_ticks(1);
    }
}
