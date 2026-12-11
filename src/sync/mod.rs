//! 同步原语。
//!
//! 分工：`SpinLock` 用于「关中断 + 几条指令」的极短临界区；
//! `WaitQueue` 是阻塞原语的公共基石；`Mutex` 在其上实现睡眠式互斥。
pub mod mutex;
pub mod spinlock;
pub mod waitqueue;

pub use mutex::{Mutex, MutexGuard};
pub use spinlock::SpinLock;
pub use waitqueue::WaitQueue;
