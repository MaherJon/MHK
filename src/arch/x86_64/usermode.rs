//! 从内核态进入 ring3 的入口桩。
//!
//! 进入用户态的唯一方式是 `iretq`：构造一个「中断返回帧」压栈后执行
//! iretq，CPU 依据帧内的 CS.RPL 决定降权并切换到用户栈。这里不恢复
//! 任何寄存器——用户程序的初始寄存器内容由它自己的入口约定决定。
use core::arch::global_asm;
use x86_64::VirtAddr;

use crate::arch::x86_64::gdt;

global_asm!(
    ".text",
    ".globl enter_user_mode_raw",
    ".type enter_user_mode_raw, @function",
    "enter_user_mode_raw:",
    // 参数：rdi = 用户入口 rip, rsi = 用户栈顶, rdx = 用户 CS, rcx = 用户 SS
    // iretq 按 rip, cs, rflags, rsp, ss 的顺序出栈，故压栈顺序相反
    "push rcx",
    "push rsi",
    // 0x202 = 保留位 + IF：用户态必须开着中断，否则时钟抢占停止
    "push 0x202",
    "push rdx",
    "push rdi",
    "iretq",
    // Linux ABI 专用入口：先把 iret 帧压好，再把通用寄存器全部清零，
    // 复刻 execve 的「全新进程」语义（glibc 的 _start 依赖 rdx == 0
    // 表示没有动态链接器；其它寄存器为 0 也是 Linux 的实际行为）
    ".globl enter_user_mode_zeroed_raw",
    ".type enter_user_mode_zeroed_raw, @function",
    "enter_user_mode_zeroed_raw:",
    "push rcx",
    "push rsi",
    "push 0x202",
    "push rdx",
    "push rdi",
    "xor eax, eax",
    "xor ebx, ebx",
    "xor ecx, ecx",
    "xor edx, edx",
    "xor esi, esi",
    "xor edi, edi",
    "xor ebp, ebp",
    "xor r8d, r8d",
    "xor r9d, r9d",
    "xor r10d, r10d",
    "xor r11d, r11d",
    "xor r12d, r12d",
    "xor r13d, r13d",
    "xor r14d, r14d",
    "xor r15d, r15d",
    "iretq",
);

unsafe extern "C" {
    fn enter_user_mode_raw(entry: u64, stack_top: u64, cs: u64, ss: u64) -> !;
    fn enter_user_mode_zeroed_raw(entry: u64, stack_top: u64, cs: u64, ss: u64) -> !;
}

/// 进入 ring3，从 `entry` 开始执行，用户栈顶为 `stack_top`。
///
/// # Safety
/// 调用者必须保证：
/// - `entry` 与 `stack_top` 所处的用户页已在**当前地址空间**中映射，且
///   带 `USER_ACCESSIBLE` 位（内核半区页对 ring3 不可访问）；
/// - `TSS.RSP0` 指向本线程有效的内核栈顶——否则下一次中断/系统调用
///   会落到不该用的栈上（调度器 [`crate::task::scheduler`] 每次切换前
///   已按目标线程写入，正常路径无需手动设置）；
/// - 调用点不在任何锁的临界区内（用户态可能长时间不返回，甚至永不返回）。
pub unsafe fn enter_user_mode(entry: VirtAddr, stack_top: VirtAddr) -> ! {
    let (cs, ss) = gdt::user_selectors();
    // 选择子低两位是 RPL：必须显式置 3，否则 iretq 降权到 ring3 时 #GP
    let cs = cs.0 as u64 | 3;
    let ss = ss.0 as u64 | 3;
    unsafe { enter_user_mode_raw(entry.as_u64(), stack_top.as_u64(), cs, ss) }
}

/// 以 **Linux `execve` 语义**进入 ring3：通用寄存器全部清零。
///
/// 静态 glibc 的 `_start` 把 `rdx` 当作「动态链接器给的 rtld_fini」，
/// 非零会在退出时跳到野地址；Linux 内核在 execve 时清零全部通用寄存器，
/// 这里照做。
///
/// # Safety
/// 同 [`enter_user_mode`]。
pub unsafe fn enter_user_mode_zeroed(entry: VirtAddr, stack_top: VirtAddr) -> ! {
    let (cs, ss) = gdt::user_selectors();
    let cs = cs.0 as u64 | 3;
    let ss = ss.0 as u64 | 3;
    unsafe { enter_user_mode_zeroed_raw(entry.as_u64(), stack_top.as_u64(), cs, ss) }
}
