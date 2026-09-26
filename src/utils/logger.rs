//! 内核日志：同时输出到 VGA 文本缓冲与 16550 串口。
use core::cell::UnsafeCell;
use core::fmt::{self, Write};

use log::{Level, LevelFilter, Metadata, Record};
use spin::{Mutex, Once};
use uart_16550::SerialPort;

// ---------------------------------------------------------------------------
// VGA 文本模式 (80x25)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Color {
    Black = 0,
    Blue = 1,
    Green = 2,
    Cyan = 3,
    Red = 4,
    Magenta = 5,
    Brown = 6,
    LightGray = 7,
    DarkGray = 8,
    LightBlue = 9,
    LightGreen = 10,
    LightCyan = 11,
    LightRed = 12,
    Pink = 13,
    Yellow = 14,
    White = 15,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
struct ColorCode(u8);

impl ColorCode {
    const fn new(foreground: Color, background: Color) -> Self {
        ColorCode((background as u8) << 4 | (foreground as u8))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct ScreenChar {
    ascii_byte: u8,
    color_code: ColorCode,
}

const BUFFER_HEIGHT: usize = 25;
const BUFFER_WIDTH: usize = 80;

/// 最小 volatile 包装：防止编译器优化掉对显存的读写。
#[repr(transparent)]
struct Volatile<T> {
    value: UnsafeCell<T>,
}

impl<T: Copy> Volatile<T> {
    fn read(&self) -> T {
        // SAFETY: 显存地址有效，volatile 读写是唯一访问方式
        unsafe { core::ptr::read_volatile(self.value.get()) }
    }

    fn write(&mut self, value: T) {
        // SAFETY: 同上
        unsafe { core::ptr::write_volatile(self.value.get(), value) }
    }
}

#[repr(transparent)]
struct Buffer {
    chars: [[Volatile<ScreenChar>; BUFFER_WIDTH]; BUFFER_HEIGHT],
}

struct VgaWriter {
    column: usize,
    color_code: ColorCode,
    buffer: &'static mut Buffer,
}

impl VgaWriter {
    /// SAFETY: 0xb8000 是 VGA 文本缓冲，bootloader 已将其恒等映射。
    unsafe fn new() -> Self {
        let buffer = unsafe { &mut *(0xb8000 as *mut Buffer) };
        VgaWriter {
            column: 0,
            color_code: ColorCode::new(Color::LightGreen, Color::Black),
            buffer,
        }
    }

    fn write_byte(&mut self, byte: u8) {
        match byte {
            b'\n' => self.new_line(),
            byte => {
                if self.column >= BUFFER_WIDTH {
                    self.new_line();
                }
                let row = BUFFER_HEIGHT - 1;
                let col = self.column;
                self.buffer.chars[row][col].write(ScreenChar {
                    ascii_byte: byte,
                    color_code: self.color_code,
                });
                self.column += 1;
            }
        }
    }

    fn new_line(&mut self) {
        for row in 1..BUFFER_HEIGHT {
            for col in 0..BUFFER_WIDTH {
                let c = self.buffer.chars[row][col].read();
                self.buffer.chars[row - 1][col].write(c);
            }
        }
        self.clear_row(BUFFER_HEIGHT - 1);
        self.column = 0;
    }

    fn clear_row(&mut self, row: usize) {
        let blank = ScreenChar {
            ascii_byte: b' ',
            color_code: self.color_code,
        };
        for col in 0..BUFFER_WIDTH {
            self.buffer.chars[row][col].write(blank);
        }
    }
}

impl Write for VgaWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            self.write_byte(byte);
        }
        Ok(())
    }
}

static VGA: Once<Mutex<VgaWriter>> = Once::new();

fn vga() -> &'static Mutex<VgaWriter> {
    VGA.call_once(|| Mutex::new(unsafe { VgaWriter::new() }))
}

// ---------------------------------------------------------------------------
// 串口 (COM1, 0x3F8)
// ---------------------------------------------------------------------------

static SERIAL1: Once<Mutex<SerialPort>> = Once::new();

fn serial() -> &'static Mutex<SerialPort> {
    SERIAL1.call_once(|| {
        let mut port = unsafe { SerialPort::new(0x3F8) };
        port.init();
        Mutex::new(port)
    })
}

// ---------------------------------------------------------------------------
// log crate 适配
// ---------------------------------------------------------------------------

struct KernelLogger;

impl log::Log for KernelLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Trace
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // 先写串口（对调试最有用），再写 VGA
        let mut port = serial().lock();
        let _ = write!(port, "[{:<5}] {}\r\n", record.level(), record.args());
        drop(port);
        let mut writer = vga().lock();
        let _ = write!(writer, "[{:<5}] {}\n", record.level(), record.args());
    }

    fn flush(&self) {}
}

/// 初始化全局日志（VGA + 串口），默认级别 Info。
pub fn init() {
    let _ = log::set_logger(&KernelLogger).map(|()| log::set_max_level(LevelFilter::Info));
}

/// panic 路径的尽力输出：串口优先，再写 VGA（红底白字）。
///
/// TODO: 防止在持有日志锁时 panic 导致的自旋死锁。
pub fn panic_print(info: &core::panic::PanicInfo<'_>) {
    {
        let mut port = serial().lock();
        let _ = write!(port, "\n!!! PANIC !!!\n{info}\r\n");
    }
    {
        let mut writer = vga().lock();
        writer.color_code = ColorCode::new(Color::White, Color::Red);
        writer.write_byte(b'\n');
        let _ = write!(writer, "PANIC: {info}\n");
    }
}
