//! 任务子系统：线程对象与调度器。
pub mod scheduler;
pub mod thread;

/// 初始化任务子系统。
pub fn init() {
    log::info!("task subsystem ready (round-robin scheduler with context switching)");
}
