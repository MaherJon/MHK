//! 微基准：系统调用往返与上下文切换开销（`--features bench` 启用）。
//!
//! 指标以 TSC 周期为单位：不假设主频，因此跨机器只比较数量级，不做
//! 绝对时间换算。两段测量都在内核线程里跑，避免用户态程序干扰——
//! `int 0x80` 的陷阱路径（压栈、开中断、分发、iretq）与用户态发起时
//! 完全一致。
use core::sync::atomic::{AtomicBool, Ordering};

use crate::syscall;
use crate::task::scheduler;

/// 上下文切换测量的 yield 次数。
const SWITCH_ITERS: u64 = 10_000;
/// 系统调用测量的次数。
const SYSCALL_ITERS: u64 = 10_000;

/// pong 线程的退出标志。
static PONG_DONE: AtomicBool = AtomicBool::new(false);

/// 启动基准线程（在 idle 主循环之前调用，本身立即返回）。
pub fn run() {
    scheduler::spawn("bench", bench_thread);
}

fn bench_thread() {
    bench_context_switch();
    bench_syscall();
    log::info!("[bench] done");
}

/// 两个线程互让：每次 yield 都触发一次真实的上下文切换。
fn bench_context_switch() {
    scheduler::spawn("bench-pong", pong);
    // 先让 pong 跑起来，保证后续每次 yield 都是真正的双边切换
    scheduler::yield_now();

    let start = rdtsc();
    for _ in 0..SWITCH_ITERS {
        scheduler::yield_now();
    }
    let elapsed = rdtsc() - start;
    PONG_DONE.store(true, Ordering::Relaxed);

    log::info!(
        "[bench] context switch: {} cycles per yield round trip ({} round trips, {} cycles)",
        elapsed / SWITCH_ITERS,
        SWITCH_ITERS,
        elapsed
    );
}

fn pong() {
    while !PONG_DONE.load(Ordering::Relaxed) {
        scheduler::yield_now();
    }
}

/// 一次系统调用的完整往返（陷入 + 分发 + 返回）。
fn bench_syscall() {
    // 预热：首次陷入会打印诊断，不计入统计
    raw_syscall(syscall::SYS_KEY_READ);
    let start = rdtsc();
    for _ in 0..SYSCALL_ITERS {
        raw_syscall(syscall::SYS_KEY_READ);
    }
    let elapsed = rdtsc() - start;
    log::info!(
        "[bench] syscall: {} cycles per int 0x80 round trip ({} calls, {} cycles)",
        elapsed / SYSCALL_ITERS,
        SYSCALL_ITERS,
        elapsed
    );
}

/// 直接触发一次 `int 0x80`（寄存器约定与用户态一致）。
fn raw_syscall(nr: u64) -> u64 {
    let ret: u64;
    // SAFETY: 桩会保存/恢复全部通用寄存器，iretq 返回本函数
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") nr => ret,
            in("rdi") 0u64,
            in("rsi") 0u64,
            in("rdx") 0u64,
            in("rcx") 0u64,
        );
    }
    ret
}

fn rdtsc() -> u64 {
    // SAFETY: rdtsc 在 ring0 恒可用
    unsafe { core::arch::x86_64::_rdtsc() }
}
