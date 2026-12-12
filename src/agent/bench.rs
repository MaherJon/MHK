//! agent 指令吞吐与量子调度开销基准（`--features bench` 启用）。
//!
//! 与 [`crate::task::bench`] 一样用 TSC 周期作单位：不假设主频，只比较
//! 数量级。测量直接打在执行引擎上（不经过运行器线程），因此数值是
//! 「VM 解码 + 执行 + 量子返回」的纯开销，不受中断与通道抖动影响。
use crate::agent::object::{Agent, AgentId};
use crate::agent::sched::QUANTUM;
use crate::agent::vm::{self, Op, encode};

/// 量子次数。
const QUANTA: u64 = 20_000;

/// 启动基准线程（立即返回）。
pub fn run() {
    crate::task::scheduler::spawn("bench-agent", bench_thread);
}

fn bench_thread() {
    // 紧凑循环：`r0 += r1; jmp 1`——两次数据指令后回跳，贴近真实负载
    let program = alloc::vec![
        encode(Op::Movi, 1, 0, 1),
        encode(Op::Add, 0, 1, 0),
        encode(Op::Jmp, 0, 0, 1),
    ];
    let mut agent = Agent::new(AgentId(0), "bench", program);
    let total = QUANTA * QUANTUM as u64;

    let start = rdtsc();
    for _ in 0..QUANTA {
        // 程序是死循环（无 Halt），每次必然跑满一个量子
        let _ = vm::run_quantum(&mut agent, QUANTUM);
    }
    let elapsed = rdtsc() - start;

    log::info!(
        "[bench] agent: {} cycles per instruction ({} instructions)",
        elapsed / total,
        total
    );
    log::info!(
        "[bench] agent dispatch: {} cycles per {QUANTUM}-instruction quantum (VM only)",
        elapsed / QUANTA
    );
}

fn rdtsc() -> u64 {
    // SAFETY: rdtsc 在 ring0 恒可用
    unsafe { core::arch::x86_64::_rdtsc() }
}
