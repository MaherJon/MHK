//! AArch64 架构层。
//!
//! 引导阶段只包含启动必须的四件事：串口输出、MMU、异常向量、generic timer。
//! 中断控制器（GIC）、SMP 启动、帧缓冲等留到下一步，按真机探测结果补齐。
pub mod blackbox;
pub mod exceptions;
pub mod fb;
pub mod mmu;
pub mod psci;
pub mod serial;
pub mod timer;
pub mod uart_dm;
pub mod wdt;

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

/// 引导器传入的设备树物理地址（`boot.S` 在进 EL1 后立刻写入）。
///
/// LK 与 QEMU 都通过 x0 传递 DTB；真机上的串口、MDSS 帧缓冲参数都要从这里读，
/// 所以必须在碰任何可能改动 x0 的代码之前保存下来。
#[unsafe(no_mangle)]
pub static DTB_PTR: AtomicU64 = AtomicU64::new(0);

/// 取引导器传入的 DTB 地址（0 表示引导器没有提供）。
pub fn dtb_ptr() -> u64 {
    DTB_PTR.load(Ordering::Relaxed)
}

/// 引导器跳进来时的 SCTLR_EL1（MMU/缓存状态）。
///
/// LK 正常会关掉 MMU 与缓存再跳，但不同版本行为不一；记下来便于真机排查。
#[unsafe(no_mangle)]
pub static BOOT_SCTLR: AtomicU64 = AtomicU64::new(0);

pub fn boot_sctlr() -> u64 {
    BOOT_SCTLR.load(Ordering::Relaxed)
}

/// 当前异常级别（1 = EL1，2 = EL2，3 = EL3）。
pub fn current_el() -> u64 {
    let value: u64;
    // SAFETY: CurrentEL 是只读系统寄存器，任何异常级别都可读
    unsafe { asm!("mrs {}, currentel", out(reg) value) };
    (value >> 2) & 0x3
}

/// MIDR_EL1：实现者（[23:16]）与部件号（[15:4]），用来区分 QEMU 的 cortex-a53
/// 与真机 SoC。
pub fn midr() -> u64 {
    let value: u64;
    // SAFETY: MIDR_EL1 在 EL1 可读
    unsafe { asm!("mrs {}, midr_el1", out(reg) value) };
    value
}

/// 停止当前核：屏蔽全部中断后进入 WFE 循环。
///
/// 引导阶段没有调度器，遇到无法恢复的异常就停在这里，等串口日志/调试器接手。
pub fn halt() -> ! {
    // SAFETY: DAIF 屏蔽是 EL1 合法操作；WFE 在无事件时低功耗等待
    unsafe {
        asm!("msr daifset, #0xf");
        loop {
            asm!("wfe");
        }
    }
}
