//! 抢占调度自检（`--features preempt-selftest`）。
//!
//! 启动两个**从不主动让出**的忙循环线程：它们只在时钟节拍推进时打印
//! 进度，因此二者能交替输出就证明「时钟中断内的抢占切换」生效。
//! 若抢占失效，先启动者会独自跑完整个时间窗，第二个线程的日志完全缺失。
use crate::task::scheduler;

/// 自检窗口（时钟节拍数，PIT ~18.2Hz 下约 1.6 秒）。
const WINDOW_TICKS: u64 = 30;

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
    log::info!("[selftest] {name} finished ({} ticks)", WINDOW_TICKS);
}

fn spin_a() {
    spin("spin-a");
}

fn spin_b() {
    spin("spin-b");
}

/// 派生两个忙循环线程（入口返回即由 trampoline 结束线程）。
pub fn spawn_spinners() {
    log::info!("[selftest] preemption selftest: 2 busy loops, {WINDOW_TICKS} ticks");
    scheduler::spawn("spin-a", spin_a);
    scheduler::spawn("spin-b", spin_b);
}
