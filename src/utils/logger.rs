//! 内核日志适配：把 `log` 记录转发到控制台（串口 + 帧缓冲/VGA）。
//!
//! 具体输出设备、加锁策略与回退逻辑都在 [`crate::utils::console`]；这里
//! 只负责级别过滤与「中断上下文丢弃计数」这类统计。
use core::sync::atomic::{AtomicU64, Ordering};

use log::{LevelFilter, Log, Metadata, Record};

use crate::utils::console;

struct KernelLogger;

/// 中断上下文里因输出锁不可用而被丢弃的日志条数（诊断用）。
static DROPPED_LOGS: AtomicU64 = AtomicU64::new(0);

/// 中断上下文里因输出锁不可用而丢弃的日志条数。
pub fn dropped_logs() -> u64 {
    DROPPED_LOGS.load(Ordering::Relaxed)
}

impl Log for KernelLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::Level::Trace
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        if !console::log_line(record.level(), *record.args()) {
            DROPPED_LOGS.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn flush(&self) {}
}

/// 初始化控制台（串口 + 屏幕）并安装全局日志器，默认级别 Info。
pub fn init() {
    console::init();
    let _ = log::set_logger(&KernelLogger).map(|()| log::set_max_level(LevelFilter::Info));
}
