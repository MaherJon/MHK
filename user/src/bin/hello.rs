//! MHK 最小示例程序：打印自己的 pid，随后以退出码 0 结束。
//!
//! shell 里执行 `spawn hello` 即可看到「创建进程 -> 进入 ring3 -> 退出」
//! 的完整生命周期（内核会记录线程退出）。
#![no_std]
#![no_main]

use core::panic::PanicInfo;

use mhk_user::{Line, exit, getpid};

/// 程序入口。
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let mut line = Line::new();
    line.push(b"[hello] started in ring3, pid ")
        .dec(getpid())
        .push(b"\n");
    line.flush();
    exit(0);
}

/// panic 即异常退出。
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    exit(1);
}
