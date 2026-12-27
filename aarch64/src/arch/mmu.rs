//! MMU：39 位虚拟地址、4 KiB 粒度、L1 块描述符（1 GiB 一块）的恒等映射。
//!
//! 为什么用 1 GiB 块：引导阶段只需要「能访问 RAM 与外设窗口」，用一张
//! 512 项的 L1 表（T0SZ=25 时页表走位从 L1 开始）就能覆盖 512 GiB，
//! 不必再维护 L2/L3；等需要细粒度权限（用户态、framebuffer 只写等）
//! 再往下拆。
//!
//! 地址布局（QEMU `virt` 与 MSM8937 共用一套）：
//! - `0x0000_0000..0x4000_0000`：设备内存（PL011、GIC、MDSS 等 MMIO）
//! - `0x4000_0000..0x1_0000_0000`：普通内存（QEMU 的 RAM / 手机的 DRAM）
//!
//! 两个平台的 RAM 都在这 4 GiB 之内（Note 5A 是 2/3 GB 机型），更高地址
//! 暂不映射：引导阶段没有任何东西会碰到它们。
use core::arch::asm;

/// 4 KiB 粒度下 L1 表有 512 个表项，每项描述 1 GiB。
#[repr(C, align(4096))]
struct L1Table([u64; 512]);

static mut L1: L1Table = L1Table([0; 512]);

const DESC_VALID: u64 = 1 << 0;
const ATTR_DEVICE: u64 = 1 << 2; // AttrIndx = 1 -> MAIR attr1（Device-nGnRnE）
const SH_INNER: u64 = 0b11 << 8;
const AF: u64 = 1 << 10;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;

/// MAIR：attr0（低 8 位）= Normal 写回可缓存，attr1（次 8 位）= 0 即
/// Device-nGnRnE，故整值就是 0xff。
const MAIR: u64 = 0xff;

/// 39 位 VA、4 KiB 粒度（TG0/TG1 都是 0b00/0b10）、TTBR1 关闭（EPD1=1，但
/// TG1 仍必须是合法的 4 KiB）、物理地址 40 位（1 TiB）。
const TCR: u64 = 25
    | (0b01 << 8)
    | (0b01 << 10)
    | (0b11 << 12)
    | (25 << 16)
    | (1 << 23)
    | (0b10 << 30)
    | 0b010 << 32;

pub fn init() {
    let l1 = &raw mut L1;
    // SAFETY: L1 是本模块独占的静态页表，且此时 MMU 未开，VA == PA
    unsafe {
        let entries = &mut (*l1).0;
        for entry in entries.iter_mut() {
            *entry = 0;
        }
        // 0..1 GiB：设备区。可执行位一并关掉，跳进去会立刻触发异常
        entries[0] = DESC_VALID | ATTR_DEVICE | AF | PXN | UXN;
        // 1..4 GiB：普通内存，可缓存、可执行（内核代码就在这里）。
        // 块描述符的 [47:30] 是输出地址，索引 i 对应物理 i * 1 GiB，
        // 漏掉这一项会让每个块都指回物理 0，开 MMU 后立刻取指失败。
        for (i, entry) in entries.iter_mut().enumerate().take(4).skip(1) {
            *entry = DESC_VALID | SH_INNER | AF | UXN | ((i as u64) << 30);
        }
    }

    let ttbr0 = l1 as u64;
    // SAFETY: 写的是 EL1 的转换配置寄存器；TTBR0 指向本模块的 L1 表，
    // 表项描述的 4 GiB 恒等映射覆盖当前执行地址与栈
    unsafe {
        asm!("msr mair_el1, {}", in(reg) MAIR);
        asm!("msr tcr_el1, {}", in(reg) TCR);
        asm!("msr ttbr0_el1, {}", in(reg) ttbr0);
        asm!("isb");
        asm!("tlbi vmalle1");
        asm!("dsb nsh");
        asm!("isb");

        let mut sctlr: u64;
        asm!("mrs {}, sctlr_el1", out(reg) sctlr);
        // M=1 开 MMU，C=1 开数据缓存，I=1 开指令缓存，SA=0 关对齐检查
        sctlr |= 1 << 0 | 1 << 2 | 1 << 12;
        asm!("msr sctlr_el1, {}", in(reg) sctlr);
        asm!("isb");
    }
}

/// MMU 是否已开启（读 SCTLR_EL1.M），用于启动自检。
pub fn is_enabled() -> bool {
    let sctlr: u64;
    // SAFETY: SCTLR_EL1 在 EL1 可读
    unsafe { asm!("mrs {}, sctlr_el1", out(reg) sctlr) };
    sctlr & 1 != 0
}

/// 当前 TTBR0_EL1 指向的 L1 表物理地址。
pub fn ttbr0() -> u64 {
    let ttbr: u64;
    // SAFETY: TTBR0_EL1 在 EL1 可读
    unsafe { asm!("mrs {}, ttbr0_el1", out(reg) ttbr) };
    ttbr
}
