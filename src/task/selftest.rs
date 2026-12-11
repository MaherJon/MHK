//! 抢占与回收自检（`--features preempt-selftest`）。
//!
//! 两个忙循环线程**从不主动让出**：它们只在时钟节拍推进时打印进度，
//! 因此二者交替输出就证明「时钟中断内的抢占切换」生效；若抢占失效，
//! 先启动者会独自跑完整个时间窗。
//!
//! 另派生一个 churn 线程反复「派生 -> 让出 -> 退出 -> 回收」，用
//! 物理帧分配量验证退出线程的内核栈确实被释放（未回收时每轮泄漏
//! 16 KiB 栈，帧数会线性增长）。
use crate::task::scheduler;

/// 自检窗口（时钟节拍数，PIT ~18.2Hz 下约 1.6 秒）。
const WINDOW_TICKS: u64 = 30;
/// churn 线程的派生/退出轮数。
const CHURN_ROUNDS: usize = 10;

fn spin(name: &'static str) {
    let start = scheduler::ticks();
    let mut last = start;
    while scheduler::ticks() - start < WINDOW_TICKS {
        let now = scheduler::ticks();
        if now != last {
            last = now;
            log::info!("[selftest] {name} alive at tick {now}");
        }
    }
    log::info!("[selftest] {name} finished ({WINDOW_TICKS} ticks)");
}

fn spin_a() {
    spin("spin-a");
}

fn spin_b() {
    spin("spin-b");
}

/// 立即返回的空线程：派生后由 trampoline 直接结束。
fn noop() {}

fn churn() {
    let before = crate::memory::frame_allocator::allocated_frames();
    for _ in 0..CHURN_ROUNDS {
        scheduler::spawn("churn-child", noop);
        scheduler::yield_now(); // 让子线程运行并退出
        scheduler::reclaim_dead(); // 回收其内核栈
    }
    let after = crate::memory::frame_allocator::allocated_frames();
    let leaked = after.saturating_sub(before);
    if leaked > 16 {
        log::error!(
            "[selftest] churn: thread stacks not reclaimed \
             ({CHURN_ROUNDS} rounds leaked {leaked} frames)"
        );
    } else {
        log::info!(
            "[selftest] churn: {CHURN_ROUNDS} spawn/exit rounds, +{leaked} frames allocated"
        );
    }
}

/// 派生两个忙循环线程与一个 churn 线程（入口返回即由 trampoline 结束线程）。
pub fn spawn_spinners() {
    log::info!("[selftest] preemption selftest: 2 busy loops, {WINDOW_TICKS} ticks");
    scheduler::spawn("spin-a", spin_a);
    scheduler::spawn("spin-b", spin_b);
    scheduler::spawn("churn", churn);
}
