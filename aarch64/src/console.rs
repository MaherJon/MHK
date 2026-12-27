//! 日志门面：同时落到串口（如果板子有）与屏幕上的文本终端。
//!
//! 手机上唯一可看的输出是屏幕：debug UART 需要焊线，所以帧缓冲终端是主线，
//! 串口只在 QEMU（PL011）等有串口的平台上启用。写 PL011 的 MMIO 在手机上会
//! 触发外部中止，因此**必须**先确定平台再初始化串口。
//!
//! 引导阶段是单核、中断屏蔽的执行环境，两个 sink 都是轮询写，不加锁。
use core::sync::atomic::{AtomicBool, Ordering};

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::arch::{blackbox, fb};

/// 串口后端由构建特性选择：真机用 Qualcomm UART DM（feature = "uart-dm"），
/// QEMU 用 PL011。两者都只做输出，不等待、不轮询状态位。
#[cfg(feature = "uart-dm")]
use crate::arch::uart_dm as uart;

#[cfg(not(feature = "uart-dm"))]
use crate::arch::serial as uart;

static SERIAL_ENABLED: AtomicBool = AtomicBool::new(false);

struct KernelLogger;

impl Log for KernelLogger {
    fn enabled(&self, _metadata: &Metadata) -> bool {
        true
    }

    fn log(&self, record: &Record) {
        let level = match record.level() {
            Level::Error => "ERROR",
            Level::Warn => "WARN ",
            Level::Info => "INFO ",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        };
        if SERIAL_ENABLED.load(Ordering::Relaxed) {
            uart::write_fmt(format_args!("[{level}] {}\n", record.args()));
        }
        fb::console_write_fmt(format_args!("[{level}] {}\n", record.args()));
        // 黑匣子：手机上屏幕与串口都不可用，这段是复位后唯一能取到的证据
        blackbox::write_fmt(format_args!("[{level}] {}\n", record.args()));
    }

    fn flush(&self) {}
}

static LOGGER: KernelLogger = KernelLogger;

/// 初始化日志：`serial_port` 为 false 时完全不碰串口硬件。
pub fn init(serial_port: bool) {
    SERIAL_ENABLED.store(serial_port, Ordering::Relaxed);
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(LevelFilter::Info);
}

/// 绕过 logger 直接写串口（panic 路径用：logger 可能还没装好或被占用）。
pub fn write_serial_fmt(args: core::fmt::Arguments) {
    if SERIAL_ENABLED.load(Ordering::Relaxed) {
        uart::write_fmt(args);
    }
}
