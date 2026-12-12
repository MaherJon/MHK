//! 任务子系统：线程对象与调度器。
#[cfg(feature = "bench")]
pub mod bench;
pub mod scheduler;
#[cfg(feature = "preempt-selftest")]
pub mod selftest;
pub mod thread;

/// 初始化任务子系统。
pub fn init() {
    log::info!("task subsystem ready (preemptive round-robin scheduler)");
}
