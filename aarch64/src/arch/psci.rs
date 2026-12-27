//! PSCI：真机上的「自保」——引导失败时自动复位回 Android。
//!
//! 内核如果停在死循环里，设备看起来就跟变砖一样（黑屏、无响应、只能长按电源）。
//! msm8937 的 CPU 节点声明了 `enable-method = "psci"`，所以可以从 EL1 直接
//! 用 `smc #0` 调 PSCI `SYSTEM_RESET` 让 SoC 自己重启。
use core::arch::asm;
use core::sync::atomic::{AtomicU8, Ordering};

/// PSCI `SYSTEM_RESET`（SMC32/SMC64 约定里的 64 位功能号）。
const PSCI_SYSTEM_RESET: u64 = 0x8400_0009;

/// 0 = `smc`（高通真机），1 = `hvc`（QEMU virt 的默认 conduit）。
static CONDUIT: AtomicU8 = AtomicU8::new(0);

/// 按设备树 `/psci/method` 选择调用方式；没有该节点时按 smc 处理。
pub fn set_conduit(method: Option<&str>) {
    let conduit = match method {
        Some("hvc") => 1,
        _ => 0,
    };
    CONDUIT.store(conduit, Ordering::Relaxed);
}

/// 调 PSCI `SYSTEM_RESET`；返回说明平台没实现（正常复位时不会返回）。
fn try_system_reset() -> bool {
    let ret: u64;
    if CONDUIT.load(Ordering::Relaxed) == 1 {
        // SAFETY: HVC 由 EL1 发起交给 hypervisor/EL3；未实现时以错误码返回
        unsafe {
            asm!(
                "hvc #0",
                inout("x0") PSCI_SYSTEM_RESET => ret,
                in("x1") 0u64,
                in("x2") 0u64,
                in("x3") 0u64,
                options(nostack),
            );
        }
    } else {
        // SAFETY: SMC 在 EL1 发起，由 EL3/安全世界处理；若平台未实现 PSCI，
        // 只会以错误码返回（或陷入 EL3 后返回），不破坏内存
        unsafe {
            asm!(
                "smc #0",
                inout("x0") PSCI_SYSTEM_RESET => ret,
                in("x1") 0u64,
                in("x2") 0u64,
                in("x3") 0u64,
                options(nostack),
            );
        }
    }
    ret == 0
}

/// 等若干毫秒后复位回 Android。
///
/// 先武装 APSS 看门狗再试 PSCI：
/// - PSCI 可用 → 立刻热复位；
/// - PSCI 指令触发异常（选错 conduit 或平台未实现）→ 看门狗在几秒后兜底复位。
///
/// 两条路都是热复位，DRAM 里的黑匣子日志不会丢。
pub fn reset_after_ms(ms: u64) -> ! {
    if crate::arch::timer::frequency() > 0 {
        crate::arch::timer::busy_wait_ms(ms);
    } else {
        for _ in 0..300_000_000u32 {
            // SAFETY: 只是让出流水线
            unsafe { asm!("yield") };
        }
    }
    // 兜底：6 秒后无论如何都会复位（tick 频率未知，留足余量）
    crate::arch::wdt::arm(6);
    let _ = try_system_reset();
    // PSCI 没生效，等看门狗把 SoC 拉回来
    crate::arch::halt()
}
