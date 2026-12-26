//! `syscall` 指令入口：Linux ABI 的系统调用陷入桩（LSTAR 目标）。
//!
//! 与 `int 0x80`（[`crate::syscall`]，MHK 自有 ABI）的区别：
//! - `syscall` **不切栈**：CPU 只把 RIP 存进 `rcx`、RFLAGS 存进 `r11`，
//!   并把 CS/SS 换成 STAR 里登记的内核选择子；`rsp` 仍是用户栈。
//!   因此入口第一件事是把用户 `rsp` 存到全局变量、再把 `rsp` 换成
//!   本线程的内核栈顶（由调度器在 `prepare()` 里写好）。
//! - 返回用 `iretq` 而不是 `sysretq`：`sysretq` 要求 GDT 里 user data
//!   紧跟在 STAR 基址 +8、user code 在 +16，本内核的段布局不满足；
//!   `iretq` 直接吃我们构造好的 5 元组帧，行为与 `int 0x80` 路径一致，
//!   代价只是几十个周期，对兼容层完全够用。
//!
//! 寄存器约定（Linux x86_64）：`rax` = 调用号，参数依次为
//! `rdi, rsi, rdx, r10, r8, r9`，返回值写回 `rax`（负数 errno）。
//! `rcx`/`r11` 由 `syscall` 自己覆盖，用户态不依赖它们。
use core::arch::global_asm;
use core::sync::atomic::{AtomicU64, Ordering};

/// `syscall` 入口压好的寄存器帧（低地址在前）。
///
/// 布局必须与 [`global_asm`] 的压栈顺序一致：
/// ```text
/// rsp ->  r15      +0
///         r14      +8
///         r13      +16
///         r12      +24
///         r10      +32
///         r9       +40
///         r8       +48
///         rdi      +56
///         rsi      +64
///         rdx      +72
///         rbp      +80
///         rbx      +88
///         rax      +96   <- 返回值写回这里
///         rcx      +104  <- 用户态返回地址（syscall 自己压的）
///         r11      +112  <- 用户态 RFLAGS（syscall 自己压的）
///         rsp      +120  <- 用户栈指针（入口处保存）
/// ```
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rbp: u64,
    pub rbx: u64,
    pub rax: u64,
    pub rip: u64,
    pub rflags: u64,
    pub rsp: u64,
}

/// `syscall` 进入时的用户栈指针（单核，入口即用、返回前不再被改写）。
#[unsafe(no_mangle)]
static LINUX_USER_RSP: AtomicU64 = AtomicU64::new(0);
/// 当前线程的内核栈顶（调度器在切换线程前写入）。
#[unsafe(no_mangle)]
static LINUX_KERNEL_RSP: AtomicU64 = AtomicU64::new(0);
/// 用户态 CS/SS 选择子（含 RPL=3），`iretq` 帧里使用。
#[unsafe(no_mangle)]
static LINUX_USER_CS: AtomicU64 = AtomicU64::new(0);
#[unsafe(no_mangle)]
static LINUX_USER_SS: AtomicU64 = AtomicU64::new(0);

global_asm!(
    ".text",
    ".globl linux_syscall_entry",
    ".type linux_syscall_entry, @function",
    "linux_syscall_entry:",
    // 用户 rsp 先落全局，再切到本线程内核栈（IF 已被 SFMASK 清掉）
    "mov qword ptr [rip + LINUX_USER_RSP], rsp",
    "mov rsp, qword ptr [rip + LINUX_KERNEL_RSP]",
    // 压出完整帧：最后压的 r15 在最低地址，与 Frame 布局一致
    "push qword ptr [rip + LINUX_USER_RSP]",
    "push r11",
    "push rcx",
    "push rax",
    "push rbx",
    "push rbp",
    "push rdx",
    "push rsi",
    "push rdi",
    "push r8",
    "push r9",
    "push r10",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    // C ABI 要求 DF=0；FMASK 已经清过，这里再保险一次
    "cld",
    "mov rdi, rsp",
    // 分发里可能取自旋锁/睡眠，必须开中断（单核下持锁者需要被抢占才能释放）
    "sti",
    "call linux_dispatch",
    // 关中断改写返回值：之后不再允许中断插入，直到 iretq 交还用户态
    "cli",
    "mov qword ptr [rsp + 96], rax",
    // 只恢复本线程自己的寄存器（rcx/r11 是 syscall 覆盖的，无需还原）
    "mov r15, qword ptr [rsp + 0]",
    "mov r14, qword ptr [rsp + 8]",
    "mov r13, qword ptr [rsp + 16]",
    "mov r12, qword ptr [rsp + 24]",
    "mov r10, qword ptr [rsp + 32]",
    "mov r9,  qword ptr [rsp + 40]",
    "mov r8,  qword ptr [rsp + 48]",
    "mov rdi, qword ptr [rsp + 56]",
    "mov rsi, qword ptr [rsp + 64]",
    "mov rdx, qword ptr [rsp + 72]",
    "mov rbp, qword ptr [rsp + 80]",
    "mov rbx, qword ptr [rsp + 88]",
    "mov rax, qword ptr [rsp + 96]",
    // 构造 iret 帧：rip, cs, rflags, rsp, ss（自栈顶向下依次压入）
    "push qword ptr [rip + LINUX_USER_SS]",
    "push qword ptr [rsp + 128]",
    "push qword ptr [rsp + 128]",
    "push qword ptr [rip + LINUX_USER_CS]",
    "push qword ptr [rsp + 136]",
    "iretq",
);

unsafe extern "C" {
    fn linux_syscall_entry();
}

/// `syscall` 入口地址（写进 LSTAR）。
pub fn entry_addr() -> u64 {
    linux_syscall_entry as *const () as usize as u64
}

/// 登记用户态 CS/SS（`gdt::user_selectors()` + RPL=3）。
pub fn set_user_selectors(cs: u64, ss: u64) {
    LINUX_USER_CS.store(cs, Ordering::Relaxed);
    LINUX_USER_SS.store(ss, Ordering::Relaxed);
}

/// 登记「当前线程」的内核栈顶（调度器每次切换前调用）。
pub fn set_kernel_stack(top: u64) {
    LINUX_KERNEL_RSP.store(top, Ordering::Relaxed);
}
