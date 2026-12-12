//! MHK 用户态控制台服务。
//!
//! 独立的 `no_std` 包：与内核没有任何 Rust 依赖关系，只通过 `int 0x80`
//! 与内核交互。服务形态是「事件驱动消息循环」——清空通道消息，无事可做
//! 就挂起（`SYS_WAIT`），由发送方唤醒。键盘输入归 shell（用户态 init）
//! 处理，本服务只演示「服务 = 消息循环」。
#![no_std]
#![no_main]

use core::panic::PanicInfo;

use mhk_user::{ERR, Line, SYS_IPC_RECV, SYS_WAIT, exit, log, syscall};

/// 控制台服务监听的通道名（内核侧注册的同名通道）。
const CHANNEL: &[u8] = b"console";

/// 消息缓冲区大小（一次系统调用最多拷贝这么多字节）。
const BUF_SIZE: usize = 4096;

/// 消息缓冲区：内核把 IPC 载荷复制到这里（`.bss`，加载器已清零）。
static mut MSG_BUF: [u8; BUF_SIZE] = [0; BUF_SIZE];

/// 程序入口（链接脚本里 `ENTRY(_start)` 指向这里）。
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    log(b"[console-user] service loop started in ring3");
    loop {
        drain_messages();
        // 无事可做：挂起，直到通道来消息（发送方唤醒）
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
        line.push(b"[console-user] message, ")
            .dec(n)
            .push(b" bytes: ")
            .preview(payload)
            .log();
    }
}

/// panic 即异常退出：写一行信息后以退出码 1 结束。
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    log(b"[console-user] panic");
    exit(1);
}
