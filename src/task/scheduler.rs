//! 简单的轮转（Round-Robin）调度器。
//!
//! 最小实现：维护就绪队列，`poll()` 完成一次轮转。
//! TODO: 保存/恢复寄存器上下文与地址空间，实现抢占式切换
//!       （时钟节拍已就绪，见 `tick()`）。
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::spinlock::SpinLock;
use crate::task::thread::{Thread, ThreadId, ThreadState};

/// 自启动以来的时钟节拍数（由定时器中断递增，无锁）。
static TICKS: AtomicU64 = AtomicU64::new(0);

struct Scheduler {
    ready: VecDeque<Thread>,
    next_id: u64,
    /// 已完成的调度轮转次数。
    switches: u64,
}

impl Scheduler {
    const fn new() -> Self {
        Scheduler {
            ready: VecDeque::new(),
            next_id: 1,
            switches: 0,
        }
    }
}

static SCHEDULER: SpinLock<Scheduler> = SpinLock::new(Scheduler::new());

/// 派生一个新内核线程并加入就绪队列。
pub fn spawn(name: &'static str, entry: fn()) -> ThreadId {
    let mut s = SCHEDULER.lock();
    let id = ThreadId(s.next_id);
    s.next_id += 1;
    s.ready.push_back(Thread::new(id, name, entry));
    log::info!("thread spawned: {name} (id {})", id.0);
    id
}

/// 时钟节拍回调（定时器中断上下文调用，保持无锁以避免中断死锁）。
pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    // TODO: 当前线程时间片耗尽 -> 触发抢占式上下文切换
}

/// 主循环中调用的协作式调度：把队头线程转回队尾，完成一次轮转。
/// TODO: 切换地址空间与栈指针，真正跳转到线程入口执行。
pub fn poll() {
    let mut s = SCHEDULER.lock();
    if let Some(mut t) = s.ready.pop_front() {
        t.state = ThreadState::Running;
        // TODO: 在这里执行上下文切换，运行 t.entry
        t.state = ThreadState::Ready;
        s.ready.push_back(t);
        s.switches += 1;
    }
}

/// 就绪线程数（统计用）。
pub fn ready_count() -> usize {
    SCHEDULER.lock().ready.len()
}

/// 累计时钟节拍数。
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}
