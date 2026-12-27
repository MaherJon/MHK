//! PL011 UART 输出（QEMU `virt` 的串口在 0x0900_0000）。
//!
//! 与 `uart_dm`（真机 MSM8937 的高通 UART DM）是二选一的两个后端，由 feature
//! `uart-dm` 切换；未选中的那个总会有未被引用的函数，故整个模块允许 dead_code。
#![allow(dead_code)]
use core::arch::asm;
use core::fmt::{self, Write};
use core::ptr::{read_volatile, write_volatile};

const BASE: usize = 0x0900_0000;

const DR: usize = 0x00;
const FR: usize = 0x18;
const IBRD: usize = 0x24;
const FBRD: usize = 0x28;
const LCR_H: usize = 0x2c;
const CR: usize = 0x30;
const ICR: usize = 0x44;

const FR_TXFF: u32 = 1 << 5;
const CR_UARTEN: u32 = 1 << 0;
const CR_TXE: u32 = 1 << 8;
const CR_RXE: u32 = 1 << 9;

fn reg(offset: usize) -> *mut u32 {
    (BASE + offset) as *mut u32
}

fn read(offset: usize) -> u32 {
    // SAFETY: PL011 的 MMIO 窗口在恒等映射的设备区内
    unsafe { read_volatile(reg(offset)) }
}

fn write(offset: usize, value: u32) {
    // SAFETY: 同上
    unsafe { write_volatile(reg(offset), value) }
}

/// 初始化 PL011：关 UART、清中断、8N1 + FIFO、115200（QEMU 不看波特率）。
///
/// 只应在确认板子有 PL011 时调用——手机（MSM8937）的 MMIO 空间里没有这个
/// 设备，写它会触发外部中止，而且那时还没有任何可见输出。
pub fn init_pl011() {
    write(CR, 0);
    write(ICR, 0x7ff);
    // 24 MHz 参考时钟 / (16 * 115200) = 13.02
    write(IBRD, 13);
    write(FBRD, 1);
    write(LCR_H, 0x70);
    write(CR, CR_UARTEN | CR_TXE | CR_RXE);
}

/// 写一个字节（轮询等待发送 FIFO 有空位）。
pub fn write_byte(byte: u8) {
    while read(FR) & FR_TXFF != 0 {
        // SAFETY: 仅让出流水线，不改变任何状态
        unsafe { asm!("yield") };
    }
    write(DR, byte as u32);
}

/// 按 `core::fmt` 格式化输出（日志与 panic 共用）。
pub fn write_fmt(args: fmt::Arguments) {
    struct Writer;
    impl Write for Writer {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            for byte in s.bytes() {
                write_byte(byte);
            }
            Ok(())
        }
    }
    let _ = Writer.write_fmt(args);
}
