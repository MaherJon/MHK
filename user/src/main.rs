//! MHK 用户态控制台服务。
//!
//! 独立的 `no_std` 包：与内核没有任何 Rust 依赖关系，只通过 `int 0x80`
//! 与内核交互。服务形态是「事件驱动消息循环」——先清空通道消息与按键，
//! 无事可做就挂起（`SYS_WAIT`），由发送方或键盘中断唤醒。
#![no_std]
#![no_main]

use core::panic::PanicInfo;

/// 系统调用号（与内核 `src/syscall/mod.rs` 保持一致）。
const SYS_WRITE: u64 = 0;
const SYS_EXIT: u64 = 1;
const SYS_IPC_RECV: u64 = 2;
const SYS_WAIT: u64 = 3;
const SYS_KEY_READ: u64 = 4;

/// 系统调用错误返回值（-1）。
const ERR: u64 = u64::MAX;

/// 控制台服务监听的通道名（内核侧注册的同名通道）。
const CHANNEL: &[u8] = b"console";

/// 消息缓冲区大小（一次系统调用最多拷贝这么多字节）。
const BUF_SIZE: usize = 4096;

/// 消息缓冲区：内核把 IPC 载荷复制到这里（`.bss`，加载器已清零）。
static mut MSG_BUF: [u8; BUF_SIZE] = [0; BUF_SIZE];

/// 程序入口（链接脚本里 `ENTRY(_start)` 指向这里）。
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let mut line = Line::new();
    line.push(b"[console-user] service loop started in ring3");
    line.flush();
    loop {
        drain_messages();
        drain_keys();
        // 无事可做：挂起，直到通道来消息（发送方唤醒）或按键到达（中断唤醒）
        syscall(
            SYS_WAIT,
            CHANNEL.as_ptr() as u64,
            CHANNEL.len() as u64,
            0,
            0,
        );
    }
}

/// 清空通道里积压的消息（非阻塞）。
fn drain_messages() {
    let buf = &raw mut MSG_BUF as *mut u8;
    loop {
        let n = syscall(
            SYS_IPC_RECV,
            CHANNEL.as_ptr() as u64,
            CHANNEL.len() as u64,
            buf as u64,
            BUF_SIZE as u64,
        );
        if n == ERR {
            return;
        }
        // SAFETY: 内核刚把 n 字节写进缓冲区（n ≤ cap），本线程独占缓冲区
        let payload = unsafe { core::slice::from_raw_parts(buf, n as usize) };

        let mut line = Line::new();
        line.push(b"[console-user] message, ");
        line.dec(n);
        line.push(b" bytes: ");
        line.preview(payload);
        line.flush();
    }
}

/// 清空键盘队列（非阻塞）。
fn drain_keys() {
    loop {
        let c = syscall(SYS_KEY_READ, 0, 0, 0, 0);
        if c == ERR {
            return;
        }
        let mut line = Line::new();
        line.push(b"[console-user] key: ");
        line.push(&[c as u8]);
        line.flush();
    }
}

/// 组装一行输出后一次性发出的行缓冲。
///
/// 逐字节发 `SYS_WRITE` 会让内核日志输出很多带前缀的碎片行，因此先在
/// 本地拼好整行（固定上限，不依赖堆）再发一次。
struct Line {
    buf: [u8; 192],
    len: usize,
}

impl Line {
    fn new() -> Self {
        Line {
            buf: [0; 192],
            len: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let n = bytes.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
    }

    fn dec(&mut self, mut value: u64) {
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
        self.push(&tmp[i..]);
    }

    /// 附加载荷预览：不可打印字节显示为 `.`，过长则截断并加省略号。
    fn preview(&mut self, bytes: &[u8]) {
        const LIMIT: usize = 48;
        let shown = bytes.len().min(LIMIT);
        for &b in &bytes[..shown] {
            let ch = if (0x20..0x7F).contains(&b) { b } else { b'.' };
            self.push(&[ch]);
        }
        if bytes.len() > shown {
            self.push(b"...");
        }
    }

    fn flush(&self) {
        syscall(SYS_WRITE, self.buf.as_ptr() as u64, self.len as u64, 0, 0);
    }
}

/// 系统调用封装。
///
/// 内核的 `int 0x80` 桩会完整保存/恢复通用寄存器，所以这里只需声明
/// 约定用到的寄存器：rax 传调用号并接收返回值，rdi/rsi/rdx/rcx 传参数。
fn syscall(nr: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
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

/// panic 即异常退出：写一行信息后以退出码 1 结束。
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    let message = b"[console-user] panic";
    syscall(
        SYS_WRITE,
        message.as_ptr() as u64,
        message.len() as u64,
        0,
        0,
    );
    syscall(SYS_EXIT, 1, 0, 0, 0);
    loop {
        core::hint::spin_loop();
    }
}
