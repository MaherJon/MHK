//! generic timer（CNTPCT/CNTFRQ）。
//!
//! 引导阶段先只做「计数确实在走」的自检；中断驱动的时间片（CNTP 定时器 +
//! GIC 的 PPI 30）等到上调度器时再接。
use core::arch::asm;

/// 计数器频率（Hz）。
pub fn frequency() -> u64 {
    let value: u64;
    // SAFETY: CNTFRQ_EL0 在 EL1 可读
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) value) };
    value
}

/// 物理计数器当前值（自启动起的 tick 数）。
pub fn counter() -> u64 {
    let value: u64;
    // SAFETY: CNTPCT_EL0 在 EL1 可读
    unsafe { asm!("isb", "mrs {}, cntpct_el0", out(reg) value) };
    value
}

/// 忙等若干毫秒（引阶段没有中断与调度器，只能轮询计数器）。
pub fn busy_wait_ms(ms: u64) {
    let freq = frequency();
    if freq == 0 {
        return;
    }
    let deadline = counter() + freq / 1000 * ms;
    while counter() < deadline {
        // SAFETY: 仅让出流水线
        unsafe { asm!("yield") };
    }
}
