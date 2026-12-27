//! 异常向量表的 Rust 侧：帧布局、分发与 BRK 自检。
//!
//! 汇编侧的 `exc_common`（`src/boot.S`）保存 36 个双字后把栈帧指针交给
//! [`exception_dispatch`]，处理完再按帧里的 ELR/SPSR 执行 `eret`。因此
//! 处理器可以改帧内容来「修正」返回现场——BRK 自检就是靠把 ELR +4 跳过
//! 那条 `brk` 指令，从而验证「向量表 → 保存现场 → 返回」这条链路真的通。
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};

/// 与 `src/boot.S` 的 `exc_common` 严格一致的栈帧布局（36 * 8 = 288 字节）。
#[repr(C)]
pub struct Frame {
    /// x0..x30；x18 被向量入口借用来存向量号（见 [`Frame::vector`]）。
    pub regs: [u64; 31],
    pub esr: u64,
    pub far: u64,
    pub elr: u64,
    pub spsr: u64,
    _pad: u64,
}

impl Frame {
    /// 触发本次异常的向量号：`组 * 4 + 类型`，组 0/1/2/3 依次是
    /// Current EL(SP0)、Current EL(SPx)、Lower EL(AArch64)、Lower EL(AArch32)。
    pub fn vector(&self) -> usize {
        self.regs[18] as usize
    }

    /// ESR_EL1.EC：异常类别。
    pub fn ec(&self) -> u64 {
        (self.esr >> 26) & 0x3f
    }
}

/// `BRK` 指令执行的异常类别。
const EC_BRK: u64 = 0x3c;

static BRK_SEEN: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "C" fn exception_dispatch(frame: &mut Frame) {
    match frame.ec() {
        EC_BRK => {
            // 引导阶段唯一的合法同步异常：自检用 BRK。跳过 4 字节继续执行
            log::info!(
                "exception: BRK #{} taken (vector {}, ELR {:#x})",
                frame.esr & 0xffff,
                frame.vector(),
                frame.elr
            );
            frame.elr += 4;
            BRK_SEEN.store(true, Ordering::SeqCst);
        }
        ec => {
            log::error!(
                "unhandled exception: vector={} EC={:#x} ESR={:#x} ELR={:#x} FAR={:#x} SPSR={:#x}",
                frame.vector(),
                ec,
                frame.esr,
                frame.elr,
                frame.far,
                frame.spsr
            );
            crate::arch::halt();
        }
    }
}

/// 触发一条 `brk`，返回「向量表 -> 处理器 -> eret 回到下一条指令」是否闭环。
pub fn brk_selftest() -> bool {
    BRK_SEEN.store(false, Ordering::SeqCst);
    // SAFETY: brk 只会产生同步异常，由上面的分发器处理并跳过该指令
    unsafe { asm!("brk #0x123") };
    BRK_SEEN.load(Ordering::SeqCst)
}
