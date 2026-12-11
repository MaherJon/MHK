//! 线程上下文切换：最小 callee-saved 寄存器 + 标志寄存器保存/恢复。
//!
//! 采用「协程式」切换：System V AMD64 下被调用方负责保存
//! rbx、rbp、r12..r15，其余寄存器在切换点无需保留（调用方本就
//! 不能依赖 caller-saved 寄存器跨调用存活）。返回地址通过栈上
//! 的 `ret` 隐式恢复，因此 Context 只需保存栈指针。
//!
//! RFLAGS 一并保存/恢复：中断内抢占时被切换走的线程处于关中断
//! 状态（IF=0），恢复后必须先以 IF=0 继续执行、再由 `iretq` 恢复
//! 外层保存的标志；而普通让出的线程则携带 IF=1 恢复。若让 IF 随
//! 切换点“漏”给下一个线程，会出现「线程永久关中断 → 时钟静默」
//! 或「中断处理中途被重新打开」两类问题。
//!
//! 栈布局（switch_context 执行到 `mov [rdi], rsp` 时）：
//! ```text
//!          +--------+
//! rsp ->   |  r15   |  +0
//!          |  r14   |  +8
//!          |  r13   |  +16
//!          |  r12   |  +24
//!          |  rbx   |  +32
//!          |  rbp   |  +40
//!          | RFLAGS |  +48
//!          | retaddr|  +56   <- 上次切出时的返回点（新线程为 trampoline）
//!          +--------+
//! ```
use core::arch::global_asm;

/// 保存的 CPU 上下文（仅栈指针；被保存的寄存器与 RFLAGS 存放在被切换栈上）。
#[derive(Debug)]
#[repr(C)]
pub struct Context {
    pub rsp: u64,
}

global_asm!(
    ".text",
    ".globl switch_context",
    ".type switch_context, @function",
    "switch_context:",
    // 参数：rdi = old: *mut Context, rsi = new: *const Context
    "pushfq",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov [rdi], rsp",
    "mov rsp, [rsi]",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "popfq",
    "ret",
);

unsafe extern "C" {
    fn switch_context(old: *mut Context, new: *const Context);
}

/// 执行上下文切换：保存 `old` 的现场（含 RFLAGS），恢复 `new` 的现场。
///
/// # Safety
/// - `old`/`new` 必须指向有效且在切换完成前不会被移动/释放的 `Context`
///   （调度器使用 `Box<Context>` 保证堆地址稳定）；
/// - 调用前必须释放所有锁（恢复方可能立即尝试获取同一把锁）；
/// - `old` 所在线程的栈在恢复前必须保持有效：中断内抢占时该栈上还压着
///   中断帧，由被抢占线程自己沿 `iretq` 返回。
pub unsafe fn switch(old: *mut Context, new: *const Context) {
    unsafe { switch_context(old, new) };
}
