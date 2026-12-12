//! 系统调用：用户态通过 `int 0x80` 陷入内核。
//!
//! 约定（自定义，贴近 Linux 习惯）：
//! - `rax` = 系统调用号；
//! - `rdi`/`rsi`/`rdx` = 参数；
//! - 返回值写回 `rax`（负数取补码形式，见 [`ERR`]）。
//!
//! 之所以先用 `int 0x80` 而不是 `syscall`/`sysret`：它复用已有的 IDT 与
//! `TSS.RSP0`，与异常/硬件中断走同一条「CPU 自动切内核栈」的路径，能在
//! P3 早期把「特权级切换」这一层先验证透，再谈更快的入口。
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::ipc::registry;
use crate::memory::paging;
use crate::task::scheduler;

/// 系统调用在 IDT 中的向量号。
pub const SYSCALL_VECTOR: u8 = 0x80;

/// 系统调用号：向控制台写一段用户内存。
pub const SYS_WRITE: u64 = 0;
/// 系统调用号：结束当前线程。
pub const SYS_EXIT: u64 = 1;
/// 系统调用号：从命名通道非阻塞取一条消息到用户缓冲区。
pub const SYS_IPC_RECV: u64 = 2;
/// 系统调用号：挂起直到命名通道有消息或外部事件（如按键）到达。
pub const SYS_WAIT: u64 = 3;
/// 系统调用号：非阻塞取一个已解码按键。
pub const SYS_KEY_READ: u64 = 4;
/// 系统调用号：主动让出 CPU。
pub const SYS_YIELD: u64 = 5;
/// 系统调用号：挂起直到有按键到达。
pub const SYS_WAIT_KEY: u64 = 6;
/// 系统调用号：原样写一段用户内存到控制台（无日志前缀）。
pub const SYS_CONSOLE_WRITE: u64 = 7;
/// 系统调用号：按 ramdisk 名字启动用户程序，返回 pid。
pub const SYS_SPAWN: u64 = 8;
/// 系统调用号：把进程列表写进用户缓冲区，返回字节数。
pub const SYS_PS: u64 = 9;
/// 系统调用号：取当前进程 pid。
pub const SYS_GETPID: u64 = 10;
/// 系统调用号：把内核态 agent 列表写进用户缓冲区，返回字节数。
pub const SYS_AGENTS: u64 = 11;

/// 错误返回值（-1）。
pub const ERR: u64 = u64::MAX;
/// 单次 `write` / IPC 拷贝允许的最大字节数（防止用户态用超长拷贝压住内核）。
const MAX_BUFFER: u64 = 4096;
/// 通道名字的最大长度。
const MAX_NAME: u64 = 64;

/// `int 0x80` 时的寄存器帧。
///
/// 布局必须与 [`syscall_entry`] 的压栈顺序一致（低地址在前）：
/// ```text
/// rsp ->  r15    +0
///         r14    +8
///         r13    +16
///         r12    +24
///         r11    +32
///         r10    +40
///         r9     +48
///         r8     +56
///         rdi    +64
///         rsi    +72
///         rbp    +80
///         rdx    +88
///         rcx    +96
///         rbx    +104
///         rax    +112
///         rip    +120   <- 以下由 CPU 在特权级切换时压入
///         cs     +128
///         rflags +136
///         rsp    +144
///         ss     +152
/// ```
/// `cs` 的低两位就是陷入时的特权级——用户态陷入必定是 3。
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SyscallFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rbp: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

global_asm!(
    ".text",
    ".globl syscall_entry",
    ".type syscall_entry, @function",
    "syscall_entry:",
    // 通用寄存器全量保存：SyscallFrame 是 C ABI 下的只读快照，
    // 同时保证被中断/被抢占后恢复的寄存器与陷入时完全一致
    "push rax",
    "push rbx",
    "push rcx",
    "push rdx",
    "push rbp",
    "push rsi",
    "push rdi",
    "push r8",
    "push r9",
    "push r10",
    "push r11",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    // 用户态可以带任意 DF 进来，C ABI 要求进入函数前 DF=0
    "cld",
    "mov rdi, rsp",
    // 必须开中断再调分发：分发里可能取自旋锁/睡眠，若 IF=0，
    // 单核下持锁者被抢占后永远拿不回 CPU，形成死锁
    "sti",
    "call syscall_dispatch",
    // 关中断再改写帧：返回值要落到稍后 pop 的 rax 槽位，
    // 期间不能被中断打断（时钟抢占会保存/恢复现场，但保持简单更安全）
    "cli",
    "mov [rsp + 112], rax",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop r11",
    "pop r10",
    "pop r9",
    "pop r8",
    "pop rdi",
    "pop rsi",
    "pop rbp",
    "pop rdx",
    "pop rcx",
    "pop rbx",
    "pop rax",
    "iretq",
);

unsafe extern "C" {
    fn syscall_entry();
}

/// `syscall_entry` 的地址（IDT 门需要纯地址，不经过 ABI 检查）。
pub fn entry_addr() -> u64 {
    syscall_entry as *const () as usize as u64
}

/// 是否已打印过首次陷入信息（用于证明真的来自 ring3）。
static FIRST_TRAP: AtomicBool = AtomicBool::new(true);

/// 系统调用分发（由汇编桩以 C ABI 调用）。
///
/// # Safety
/// `frame` 必须指向 `syscall_entry` 刚刚压好的寄存器帧；函数内**不能**
/// 修改栈帧，返回值经 `rax` 回传给汇编桩写回帧内 `rax` 槽位。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn syscall_dispatch(frame: *mut SyscallFrame) -> u64 {
    // SAFETY: 指针来自汇编桩的 rsp，指向其刚保存的完整寄存器帧
    let frame = unsafe { &mut *frame };

    if FIRST_TRAP.swap(false, Ordering::Relaxed) {
        // 首次陷入时把 CS 与 CR3 打出来：CS 低两位为 3 说明确实来自
        // 用户态；CR3 应与进程创建日志里的 L4 一致，说明跑在进程地址空间
        let (cr3, _) = x86_64::registers::control::Cr3::read();
        log::info!(
            "[syscall] first trap: cs={:#x} (ring {}), cr3={:#x}, rip={:#x}, rsp={:#x}",
            frame.cs,
            frame.cs & 0b11,
            cr3.start_address().as_u64(),
            frame.rip,
            frame.rsp
        );
    }

    match frame.rax {
        SYS_WRITE => sys_write(frame.rdi, frame.rsi),
        SYS_EXIT => sys_exit(frame.rdi),
        SYS_IPC_RECV => sys_ipc_recv(frame.rdi, frame.rsi, frame.rdx, frame.rcx),
        SYS_WAIT => sys_wait(frame.rdi, frame.rsi),
        SYS_KEY_READ => sys_key_read(),
        SYS_YIELD => sys_yield(),
        SYS_WAIT_KEY => sys_wait_key(),
        SYS_CONSOLE_WRITE => sys_console_write(frame.rdi, frame.rsi),
        SYS_SPAWN => sys_spawn(frame.rdi, frame.rsi),
        SYS_PS => sys_ps(frame.rdi, frame.rsi),
        SYS_GETPID => sys_getpid(),
        SYS_AGENTS => sys_agents(frame.rdi, frame.rsi),
        nr => {
            log::warn!("[syscall] unknown syscall {nr} from rip {:#x}", frame.rip);
            ERR
        }
    }
}

/// `write(ptr, len)`：把用户内存里的字节输出到控制台。
///
/// 返回值：成功为写入字节数，指针非法为 [`ERR`]。
fn sys_write(ptr: u64, len: u64) -> u64 {
    // SAFETY: 当前地址空间即调用方地址空间；指针范围已按用户区间校验
    let Some(bytes) = (unsafe { user_slice(ptr, len, MAX_BUFFER) }) else {
        log::warn!("[syscall] write: reject user buffer {ptr:#x} len {len}");
        return ERR;
    };
    match core::str::from_utf8(bytes) {
        Ok(text) => log::info!("[user] {}", text.trim_end_matches('\n')),
        Err(_) => log::info!("[user] <{} non-UTF-8 bytes>", bytes.len()),
    }
    len
}

/// `ipc_recv(name_ptr, name_len, buf, cap)`：从命名通道非阻塞收一条消息。
///
/// 载荷被**复制**到用户缓冲区（含共享帧载荷——用户态拿不到内核的帧
/// 句柄，只能复制内容）；返回实际拷贝字节数，无消息或参数非法返回 [`ERR`]。
fn sys_ipc_recv(name_ptr: u64, name_len: u64, buf: u64, cap: u64) -> u64 {
    let Some(name) = user_name(name_ptr, name_len) else {
        log::warn!("[syscall] ipc_recv: bad channel name {name_ptr:#x}+{name_len}");
        return ERR;
    };
    let Some(channel) = registry::lookup(name) else {
        log::warn!("[syscall] ipc_recv: no channel named `{name}`");
        return ERR;
    };
    let Some(message) = channel.try_receive() else {
        return ERR;
    };
    let payload = message.payload_bytes();
    let n = payload.len().min(cap.min(MAX_BUFFER) as usize);
    if n == 0 {
        return 0;
    }
    // SAFETY: 用户缓冲区范围已按用户区间校验，且当前地址空间即调用方地址空间
    let Some(dst) = (unsafe { user_slice_mut(buf, n as u64) }) else {
        log::warn!("[syscall] ipc_recv: bad userspace buffer {buf:#x} cap {cap}");
        return ERR;
    };
    dst.copy_from_slice(&payload[..n]);
    n as u64
}

/// `wait(name_ptr, name_len)`：挂起直到命名通道有消息或外部事件唤醒。
///
/// 返回只保证「可能有事可做」（按键中断也会唤醒），用户程序需要重新
/// 轮询自己的事件源——这正是控制台服务主循环的形态。
fn sys_wait(name_ptr: u64, name_len: u64) -> u64 {
    let Some(name) = user_name(name_ptr, name_len) else {
        return ERR;
    };
    let Some(channel) = registry::lookup(name) else {
        log::warn!("[syscall] wait: no channel named `{name}`");
        return ERR;
    };
    channel.wait_for_message();
    0
}

/// `key_read()`：非阻塞取一个已解码按键，无按键返回 [`ERR`]。
fn sys_key_read() -> u64 {
    match crate::arch::x86_64::interrupts::take_key() {
        Some(c) => c as u64,
        None => ERR,
    }
}

/// `yield()`：主动让出 CPU，让同优先级线程有机会运行。
fn sys_yield() -> u64 {
    scheduler::yield_now();
    0
}

/// `wait_key()`：挂起直到有按键到达（键盘中断唤醒）。
fn sys_wait_key() -> u64 {
    crate::arch::x86_64::interrupts::wait_for_key();
    0
}

/// `console_write(ptr, len)`：把用户内存原样写到控制台（屏幕 + 串口）。
///
/// 与 [`SYS_WRITE`] 的区别是不加 `[user]` 日志前缀、不逐行记日志：
/// shell 的提示符、回显与命令输出用它，屏幕与串口内容保持一致。
fn sys_console_write(ptr: u64, len: u64) -> u64 {
    // SAFETY: 当前地址空间即调用方地址空间；范围已按用户区间校验
    let Some(bytes) = (unsafe { user_slice(ptr, len, MAX_BUFFER) }) else {
        return ERR;
    };
    crate::utils::console::write_raw(bytes);
    len
}

/// `spawn(name_ptr, name_len)`：按 ramdisk 名字启动用户程序，返回 pid。
///
/// 名字到镜像的映射留在内核：用户态只能点名 ramdisk 里已有的程序，
/// 不能提交任意字节流让内核加载。
fn sys_spawn(name_ptr: u64, name_len: u64) -> u64 {
    let Some(name) = user_name(name_ptr, name_len) else {
        log::warn!("[syscall] spawn: bad program name {name_ptr:#x}+{name_len}");
        return ERR;
    };
    match crate::process::spawn_by_name(name) {
        Some((process, _)) => process.id.0,
        None => {
            log::warn!("[syscall] spawn: no ramdisk entry named `{name}`");
            ERR
        }
    }
}

/// `ps(buf, cap)`：把进程列表（`pid name` 每行一条）写进用户缓冲区。
fn sys_ps(buf: u64, cap: u64) -> u64 {
    if cap == 0 || cap > MAX_BUFFER {
        return ERR;
    }
    // SAFETY: 当前地址空间即调用方地址空间；范围已按用户区间校验
    let Some(dst) = (unsafe { user_slice_mut(buf, cap) }) else {
        log::warn!("[syscall] ps: bad userspace buffer {buf:#x} cap {cap}");
        return ERR;
    };
    let mut out = alloc::string::String::new();
    out.push_str("pid name\n");
    for (pid, name) in crate::process::snapshot() {
        // 写入 String 不会失败；容量只受进程数量影响
        let _ = core::fmt::Write::write_fmt(&mut out, format_args!("{pid} {name}\n"));
    }
    let n = out.len().min(dst.len());
    dst[..n].copy_from_slice(&out.as_bytes()[..n]);
    n as u64
}

/// `getpid()`：当前进程 pid；内核线程调用返回 [`ERR`]。
fn sys_getpid() -> u64 {
    crate::process::current().map_or(ERR, |process| process.id.0)
}

/// `agents(buf, cap)`：把内核态 agent 列表写进用户缓冲区。
///
/// 这是 agent 运行时的**只读控制面**：用户态只能看见状态，不能创建、
/// 挂起或杀死内核 agent——能力下沉之后，控制面自然只剩观察。
fn sys_agents(buf: u64, cap: u64) -> u64 {
    if cap == 0 || cap > MAX_BUFFER {
        return ERR;
    }
    // SAFETY: 当前地址空间即调用方地址空间；范围已按用户区间校验
    let Some(dst) = (unsafe { user_slice_mut(buf, cap) }) else {
        log::warn!("[syscall] agents: bad userspace buffer {buf:#x} cap {cap}");
        return ERR;
    };
    let mut out = alloc::string::String::new();
    crate::agent::list_text(&mut out);
    let n = out.len().min(dst.len());
    dst[..n].copy_from_slice(&out.as_bytes()[..n]);
    n as u64
}

/// `exit(code)`：结束当前线程，不再返回用户态。
///
/// 这里直接走调度器的线程退出路径：CPU 从此站在别的栈上，残留在本线程
/// 内核栈上的系统调用帧随线程一起被回收。
fn sys_exit(code: u64) -> ! {
    let me = scheduler::current_id();
    log::info!(
        "[syscall] thread {} exited from ring3 with code {code}",
        me.0
    );
    scheduler::thread_exit();
}

/// 校验用户指针并转换为只读切片。
///
/// 只做「落在用户区间内 + 长度受限」的边界检查，**不**查页表：越界访问
/// 会以缺页（page fault panic）暴露出来，比静默读内核内存更好调试。
///
/// # Safety
/// 调用者必须保证 `[ptr, ptr+len)` 在当前地址空间中已映射且可读。
unsafe fn user_slice<'a>(ptr: u64, len: u64, max: u64) -> Option<&'a [u8]> {
    if len == 0 || len > max || !in_user_range(ptr, len) {
        return None;
    }
    // SAFETY: 调用者保证区间已映射可读；返回值生命周期系于调用者的使用范围
    Some(unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) })
}

/// 校验用户指针并转换为可写切片（供 IPC 收消息写入用户缓冲区）。
///
/// # Safety
/// 调用者必须保证 `[ptr, ptr+len)` 在当前地址空间中已映射且可写。
unsafe fn user_slice_mut<'a>(ptr: u64, len: u64) -> Option<&'a mut [u8]> {
    if len == 0 || len > MAX_BUFFER || !in_user_range(ptr, len) {
        return None;
    }
    // SAFETY: 调用者保证区间已映射可写；同一时刻只有本线程持有该区间
    Some(unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len as usize) })
}

/// 读取用户态传入的通道名（必须是合法 UTF-8 且长度受限）。
fn user_name(ptr: u64, len: u64) -> Option<&'static str> {
    // SAFETY: 与 user_slice 同一约定；名字只在本次系统调用内使用
    let bytes = unsafe { user_slice(ptr, len, MAX_NAME) }?;
    core::str::from_utf8(bytes).ok()
}

/// `[ptr, ptr+len)` 是否完整落在用户区间内。
fn in_user_range(ptr: u64, len: u64) -> bool {
    (paging::USER_SPACE_BASE..paging::USER_SPACE_END).contains(&ptr)
        && len <= paging::USER_SPACE_END - ptr
}
