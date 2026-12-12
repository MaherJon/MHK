//! 控制台设备层：串口 + 屏幕。
//!
//! 屏幕优先使用线性帧缓冲终端（见 [`crate::utils::framebuffer`]），
//! 检测不到 VBE 时回退到 VGA 文本模式；串口（COM1）始终输出一份，
//! 因此无头 QEMU 测试仍能从 `-serial` 读到全部日志与用户输出。
//!
//! 所有写操作都在关中断的短临界区内完成：单核下持锁期间不会被抢占，
//! 等待者自旋不会与「持有者无法运行」叠加成死锁。日志适配器为了在
//! panic 等极端场景下留下输出，改用 `try_lock`——拿不到锁就丢弃本条。
use core::cell::UnsafeCell;
use core::fmt::{self, Write};

use log::Level;
use spin::Once;
use uart_16550::SerialPort;

use crate::sync::spinlock::SpinLock;
use crate::utils::framebuffer::{self, FbConsole};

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
        // SAFETY: 由调用者保证处于 VGA 文本模式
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
            b'\x0c' => self.clear(),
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

    fn clear(&mut self) {
        for row in 0..BUFFER_HEIGHT {
            self.clear_row(row);
        }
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

// ---------------------------------------------------------------------------
// 屏幕抽象：帧缓冲优先，VGA 文本回退
// ---------------------------------------------------------------------------

/// 当前输出屏幕。
enum Screen {
    /// 尚未初始化：只输出串口。
    Off,
    /// VGA 文本模式回退。
    Vga(VgaWriter),
    /// 线性帧缓冲终端。
    Fb(FbConsole),
}

impl Write for Screen {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        match self {
            Screen::Off => Ok(()),
            Screen::Vga(writer) => writer.write_str(s),
            Screen::Fb(console) => console.write_str(s),
        }
    }
}

static SCREEN: SpinLock<Screen> = SpinLock::new(Screen::Off);

// ---------------------------------------------------------------------------
// 串口 (COM1, 0x3F8)
// ---------------------------------------------------------------------------

static SERIAL1: Once<SpinLock<SerialPort>> = Once::new();

fn serial() -> &'static SpinLock<SerialPort> {
    SERIAL1.call_once(|| {
        let mut port = unsafe { SerialPort::new(0x3F8) };
        port.init();
        SpinLock::new(port)
    })
}

// ---------------------------------------------------------------------------
// 对外接口
// ---------------------------------------------------------------------------

/// 初始化控制台：串口 + VGA 文本（帧缓冲稍后按需接管）。
pub fn init() {
    let _ = serial();
    let mut screen = SCREEN.lock_irqsave();
    // SAFETY: 此时仍在 bootloader 建立的 VGA 文本模式下
    *screen = Screen::Vga(unsafe { VgaWriter::new() });
}

/// 尝试切换到线性帧缓冲终端；返回是否成功。
///
/// 失败时保持 VGA 文本回退，调用方（内核入口）无需关心细节。
pub fn init_framebuffer() -> bool {
    let Some(console) = framebuffer::init() else {
        log::warn!("[fb] framebuffer unavailable, falling back to VGA text");
        return false;
    };
    let (cols, rows) = console.dimensions();
    *SCREEN.lock_irqsave() = Screen::Fb(console);
    log::info!("[fb] terminal ready ({cols}x{rows} cells, 8x8 font, 32bpp LFB)");
    true
}

/// 按日志级别写一行（串口 + 屏幕）。
///
/// 线程/系统调用上下文（IF=1）下正常排队等锁，日志因此不会丢：单核下
/// `lock_irqsave` 的持有者持锁期间不会被抢占，等锁者自旋必然能等到。
/// 中断上下文（IF=0）不能等锁——持锁者可能正是被本中断打断的线程——此时
/// 退回 `try_lock`，拿不到就丢弃（返回 false 由调用方计数）。
pub fn log_line(level: Level, args: fmt::Arguments<'_>) -> bool {
    if x86_64::instructions::interrupts::are_enabled() {
        write_serial(level, args, &mut serial().lock_irqsave());
        write_screen(level, args, &mut SCREEN.lock_irqsave());
        return true;
    }

    let Some(mut port) = serial().try_lock_irqsave() else {
        return false;
    };
    write_serial(level, args, &mut port);
    drop(port);

    let Some(mut screen) = SCREEN.try_lock_irqsave() else {
        return false;
    };
    write_screen(level, args, &mut screen);
    true
}

fn write_serial(level: Level, args: fmt::Arguments<'_>, port: &mut SerialPort) {
    let _ = write!(port, "[{:<5}] {}\r\n", level, args);
}

fn write_screen(level: Level, args: fmt::Arguments<'_>, screen: &mut Screen) {
    if let Screen::Fb(console) = screen {
        console.set_fg(level_color(level));
    }
    let _ = writeln!(screen, "[{:<5}] {}", level, args);
}

/// 原样写一段字节（不做日志前缀/着色），串口与屏幕各一份。
///
/// 这是用户态 `console_write` 系统调用的落地实现：shell 的提示符、回显与
/// 命令输出都走这里，因此屏幕与串口内容一致。
pub fn write_raw(bytes: &[u8]) {
    {
        let mut port = serial().lock_irqsave();
        for &byte in bytes {
            if byte == b'\n' {
                port.send(b'\r');
            }
            // 换页符只用于清屏，不发给串口终端
            if byte != 0x0c {
                port.send(byte);
            }
        }
    }
    let mut screen = SCREEN.lock_irqsave();
    match &mut *screen {
        Screen::Off => {}
        Screen::Vga(writer) => {
            for &byte in bytes {
                writer.write_byte(byte);
            }
        }
        Screen::Fb(console) => console.write_bytes(bytes),
    }
}

/// 日志级别对应的前景色（深色背景下保持可读）。
fn level_color(level: Level) -> u32 {
    match level {
        Level::Error => 0x00F06060,
        Level::Warn => 0x00E8C060,
        Level::Info => 0x00C8E8C8,
        Level::Debug => 0x0090B0C8,
        Level::Trace => 0x00809090,
    }
}

// ---------------------------------------------------------------------------
// panic 输出
// ---------------------------------------------------------------------------

/// panic 路径的尽力输出：**不等待任何锁**，直接构造独立的串口/屏幕输出器。
///
/// 单核下若 panic 发生在输出锁被持有时，等锁会永久挂死；直接写端口/显存
/// 最多与残留输出交错，可接受。
pub fn panic_print(info: &core::panic::PanicInfo<'_>) {
    let mut port = unsafe { SerialPort::new(0x3F8) };
    let _ = write!(port, "\n!!! PANIC !!!\n{info}\r\n");

    if let Some(mut screen) = SCREEN.try_lock_irqsave()
        && let Screen::Fb(console) = &mut *screen
    {
        console.set_fg(0x00FFFFFF);
        let _ = write!(console, "\nPANIC: {info}\n");
        return;
    }
    // VGA 文本回退（或屏幕锁被占用）：用独立输出器直接写显存
    // SAFETY: 0xb8000 是 VGA 文本缓冲，bootloader 已将其恒等映射
    let mut writer = unsafe { VgaWriter::new() };
    writer.color_code = ColorCode::new(Color::White, Color::Red);
    writer.write_byte(b'\n');
    let _ = writeln!(writer, "PANIC: {info}");
}
