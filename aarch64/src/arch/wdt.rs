//! APSS 看门狗：PSCI 复位不灵时的兜底热复位。
//!
//! msm8937 的 APSS watchdog 在 `0x0B017000`。使能后只要没人 kick 计数，
//! 超时就会复位 SoC——对我们是两件事：
//! 1. 内核挂住时设备能自己回来，不会停在黑屏；
//! 2. 热复位保住 DRAM，黑匣子日志（[`crate::arch::blackbox`]）才能事后读出。
//!
//! 用法是「先武装、再尝试别的复位」：PSCI 成功就立刻复位，PSCI 不灵（或指令
//! 触发异常）时看门狗兜底。
use core::arch::asm;

const WDT_BASE: usize = 0x0B01_7000;
/// 写 1 复位计数器。
const WDT_RST: usize = 0x00;
/// 写 1 使能看门狗。
const WDT_EN: usize = 0x08;
/// bark（先报警）与 bite（真复位）的超时值，单位是看门狗时钟 tick。
const WDT_BARK_TIME: usize = 0x1C;
const WDT_BITE_TIME: usize = 0x24;

fn write_reg(offset: usize, value: u32) {
    // SAFETY: APSS watchdog 寄存器在设备区，MMU 把 0..4 GiB 恒等映射为普通内存，
    // 用 volatile 保证不被优化掉
    unsafe {
        core::ptr::write_volatile((WDT_BASE + offset) as *mut u32, value);
    }
}

/// 武装看门狗：`seconds` 秒后（近似）若无人 kick 就复位。
///
/// tick 频率未知（不同平台 32.768 kHz 或 19.2 MHz），所以按 32.768 kHz 估算并
/// 留足余量——宁可晚一点复位，也不要还没写完日志就复位。
pub fn arm(seconds: u32) {
    let ticks = 32_768u32.saturating_mul(seconds.max(1));
    write_reg(WDT_RST, 1);
    write_reg(WDT_BARK_TIME, ticks / 2);
    write_reg(WDT_BITE_TIME, ticks);
    write_reg(WDT_EN, 1);
    // 让写入落到设备上（编译器与流水线都不能重排）
    // SAFETY: DSB 只做内存序同步
    unsafe { asm!("dsb sy") };
}
