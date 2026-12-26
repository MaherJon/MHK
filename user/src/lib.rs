//! MHK 用户态公共库：系统调用封装与最小输出辅助。
//!
//! 用户程序与内核没有 Rust 依赖关系，全部交互都经由 `int 0x80`
//! （约定见内核 `src/syscall/mod.rs`）。每个程序仍是独立的 `no_std`
//! binary（各自的 `_start` 与 panic handler），本 crate 只提供共用的薄层。
#![no_std]

/// 系统调用号（与内核 `src/syscall/mod.rs` 保持一致）。
pub const SYS_WRITE: u64 = 0;
pub const SYS_EXIT: u64 = 1;
pub const SYS_IPC_RECV: u64 = 2;
pub const SYS_WAIT: u64 = 3;
pub const SYS_KEY_READ: u64 = 4;
pub const SYS_YIELD: u64 = 5;
pub const SYS_WAIT_KEY: u64 = 6;
pub const SYS_CONSOLE_WRITE: u64 = 7;
pub const SYS_SPAWN: u64 = 8;
pub const SYS_PS: u64 = 9;
pub const SYS_GETPID: u64 = 10;
pub const SYS_AGENTS: u64 = 11;

/// 系统调用错误返回值（-1）。
pub const ERR: u64 = u64::MAX;

/// 系统调用封装。
///
/// 内核的 `int 0x80` 桩会完整保存/恢复通用寄存器，所以这里只需声明
/// 约定用到的寄存器：rax 传调用号并接收返回值，rdi/rsi/rdx/rcx 传参数。
pub fn syscall(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    let ret: u64;
    // SAFETY: `int 0x80` 只会进入内核 syscall 桩，桩保存并恢复全部通用
    // 寄存器后 iretq 返回，不会破坏调用者上下文
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") nr => ret,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            in("rcx") a3,
        );
    }
    ret
}

/// 原样写到控制台（屏幕 + 串口，无日志前缀）。`\x0c` 清屏。
pub fn write(bytes: &[u8]) {
    syscall(
        SYS_CONSOLE_WRITE,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
        0,
        0,
    );
}

/// 以日志形式输出（内核给每行加 `[user]` 前缀）。
pub fn log(bytes: &[u8]) {
    syscall(SYS_WRITE, bytes.as_ptr() as u64, bytes.len() as u64, 0, 0);
}

/// 非阻塞取一个 ASCII 按键；无按键返回 `None`。
pub fn key_read() -> Option<u8> {
    let key = syscall(SYS_KEY_READ, 0, 0, 0, 0);
    if key == ERR || key > 0x7F {
        None
    } else {
        Some(key as u8)
    }
}

/// 挂起当前线程直到有按键到达。
pub fn wait_key() {
    syscall(SYS_WAIT_KEY, 0, 0, 0, 0);
}

/// 启动 ramdisk 里的用户程序；成功返回 pid。
pub fn spawn(name: &[u8]) -> Option<u64> {
    let pid = syscall(SYS_SPAWN, name.as_ptr() as u64, name.len() as u64, 0, 0);
    (pid != ERR).then_some(pid)
}

/// 把进程列表（`pid name` 每行一条）写进缓冲区，返回写入字节数。
pub fn ps(buf: &mut [u8]) -> Option<usize> {
    let n = syscall(SYS_PS, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0);
    (n != ERR).then_some(n as usize)
}

/// 当前进程 pid。
pub fn getpid() -> u64 {
    syscall(SYS_GETPID, 0, 0, 0, 0)
}

/// 把内核态 agent 列表（`id name state pc=.. insns=.. mbox=..` 每行一条）
/// 写进缓冲区，返回写入字节数。
///
/// 用户态对 agent 只有观察权：创建/挂起/终止都发生在内核里。
pub fn agents(buf: &mut [u8]) -> Option<usize> {
    let n = syscall(SYS_AGENTS, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0);
    (n != ERR).then_some(n as usize)
}

/// 结束当前进程的用户线程。
pub fn exit(code: u64) -> ! {
    syscall(SYS_EXIT, code, 0, 0, 0);
    loop {
        core::hint::spin_loop();
    }
}

/// 固定容量的行缓冲：先在本地把一段输出拼好，再一次性发出。
///
/// 逐字节发系统调用会在内核日志里留下大量碎片行；固定上限则让用户态
/// 完全不依赖堆。超出容量的部分被截断。
pub struct Line {
    buf: [u8; 192],
    len: usize,
}
impl Default for Line {
    fn default() -> Self {
        Self::new()
    }
}

impl Line {
    pub const fn new() -> Self {
        Line {
            buf: [0; 192],
            len: 0,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> &mut Self {
        let n = bytes.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        self
    }

    /// 追加十进制无符号整数。
    pub fn dec(&mut self, mut value: u64) -> &mut Self {
        let mut tmp = [0u8; 20];
        let mut i = tmp.len();
        loop {
            i -= 1;
            tmp[i] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        self.push(&tmp[i..])
    }

    /// 追加载荷预览：不可打印字节显示为 `.`，过长则截断并加省略号。
    pub fn preview(&mut self, bytes: &[u8]) -> &mut Self {
        const LIMIT: usize = 48;
        let shown = bytes.len().min(LIMIT);
        for &b in &bytes[..shown] {
            let ch = if (0x20..0x7F).contains(&b) { b } else { b'.' };
            self.push(&[ch]);
        }
        if bytes.len() > shown {
            self.push(b"...");
        }
        self
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// 以日志形式发出（内核加 `[user]` 前缀）。
    pub fn log(&self) {
        log(self.as_bytes());
    }

    /// 原样写到控制台。
    pub fn flush(&self) {
        write(self.as_bytes());
    }
}

// ---------------------------------------------------------------------------
// Linux ABI（`syscall` 指令）
//
// shell 的 `ls`/`cat` 直接走 Linux 编号与内核 fd 表：与主机 gcc 编译的
// glibc 程序访问的是同一套 VFS，不会出现「用户态一套、兼容层一套」的
// 两份实现。
// ---------------------------------------------------------------------------

/// 相对当前工作目录（内核没有 cwd，按根目录解释）。
pub const AT_FDCWD: u64 = -100i64 as u64;
/// `open` 标志：只读。
pub const O_RDONLY: u64 = 0;
/// `open` 标志：必须是目录。
pub const O_DIRECTORY: u64 = 0o200000;

/// 返回值是否为负 errno（Linux ABI 的失败形式）。
pub fn failed(ret: u64) -> bool {
    ret > u64::MAX / 2
}

/// 发起一次 Linux 编号的系统调用（`syscall` 指令）。
///
/// 参数顺序是 Linux x86_64 约定（`rdi, rsi, rdx, r10`），返回值为
/// `rax`——成功是结果，失败是负 errno 的补码（见 [`failed`]）。
pub fn linux_syscall(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    let ret: u64;
    // SAFETY: `syscall` 只覆盖 rcx（返回地址）与 r11（RFLAGS），内核入口
    // 保存并恢复其余寄存器与用户栈，不会破坏调用者上下文
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            in("r10") a3,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

/// `openat(AT_FDCWD, path, flags)`：路径自动补 NUL，失败返回负 errno。
pub fn open(path: &[u8], flags: u64) -> u64 {
    let mut buf = [0u8; 160];
    if path.len() >= buf.len() {
        return u64::MAX;
    }
    buf[..path.len()].copy_from_slice(path);
    linux_syscall(257, AT_FDCWD, buf.as_ptr() as u64, flags, 0)
}

/// `read(fd, buf)`：返回读取字节数（0 = EOF），失败为负 errno。
pub fn read(fd: u64, buf: &mut [u8]) -> u64 {
    linux_syscall(0, fd, buf.as_mut_ptr() as u64, buf.len() as u64, 0)
}

/// `write(fd, bytes)`：fd 1/2 是控制台（屏幕 + 串口）。
pub fn fd_write(fd: u64, bytes: &[u8]) -> u64 {
    linux_syscall(1, fd, bytes.as_ptr() as u64, bytes.len() as u64, 0)
}

/// `close(fd)`。
pub fn close(fd: u64) -> u64 {
    linux_syscall(3, fd, 0, 0, 0)
}

/// `getdents64(fd, buf)`：把目录项写进缓冲区，返回字节数（0 = 读完）。
pub fn getdents(fd: u64, buf: &mut [u8]) -> u64 {
    linux_syscall(217, fd, buf.as_mut_ptr() as u64, buf.len() as u64, 0)
}
