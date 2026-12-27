//! Qualcomm UART DM —— msm8937 的 BLSP1 UART1（基址 `0x078af000`）。
//!
//! 刻意**不做**初始化：LK 从头到尾都在用这个串口打印（原厂 cmdline 里就是
//! `earlycon=msm_hsl_uart,0x78af000`），交到内核手上时它已经是 115200 8N1。
//! 我们只负责往 TX FIFO（`UART_DM_TF`）写字符，并按波特率节流避免堆爆 FIFO。
//!
//! 为什么不做初始化：写错 CR/MR 位会把 TX 关掉，而我们没有第二条通道去排查；
//! 沿用 LK 留下的配置是风险最小的做法。串口没接时这些写操作也只是写进外设，
//! 不会影响启动。
//!
//! 与 `serial`（PL011）是二选一的后端（feature `uart-dm`），故允许 dead_code。
#![allow(dead_code)]
use core::arch::asm;

const BASE: usize = 0x078a_f000;
/// TX FIFO：写 32 位，低字节是字符。
const UART_DM_TF: usize = 0x100;

/// 写一个字节并等它发完（115200 8N1 一个字符约 87 µs）。
fn write_byte(byte: u8) {
    // SAFETY: 设备区在 MMU 里按 Device 属性映射，volatile 写直达外设
    unsafe {
        core::ptr::write_volatile((BASE + UART_DM_TF) as *mut u32, byte as u32);
    }
    throttle();
}

fn throttle() {
    let freq = crate::arch::timer::frequency();
    if freq > 0 {
        // freq / 9000 ≈ 111 µs（19.2 MHz 与 32.768 kHz 两种常见频率都合适）
        let deadline = crate::arch::timer::counter() + freq / 9_000;
        while crate::arch::timer::counter() < deadline {
            // SAFETY: 只是让出流水线
            unsafe { asm!("yield") };
        }
    } else {
        // CNTFRQ 没写好时的兜底自旋（A53 上约 100 µs 量级）
        for _ in 0..1200u32 {
            // SAFETY: 同上
            unsafe { asm!("yield") };
        }
    }
}

pub fn write_str(text: &str) {
    for byte in text.bytes() {
        if byte == b'\n' {
            write_byte(b'\r');
        }
        write_byte(byte);
    }
}

pub fn write_fmt(args: core::fmt::Arguments) {
    use core::fmt::Write;
    struct Sink;
    impl Write for Sink {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            write_str(s);
            Ok(())
        }
    }
    let _ = Sink.write_fmt(args);
}
