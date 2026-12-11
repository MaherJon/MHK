//! 睡眠式互斥量：获取失败时把线程挂起，而不是自旋。
//!
//! 与 [`crate::sync::spinlock::SpinLock`] 的分工：
//! - 自旋锁只保护「几条指令就能改完」的短临界区，且持锁期间屏蔽中断；
//! - 睡眠式 Mutex 允许**长时间持锁**（可跨 `yield_now`、跨 IPC 收发），
//!   等锁的线程不占用 CPU，适合服务里需要串行化的较慢操作。
//!
//! 首次尝试是无锁 CAS：无竞争时不触碰等待队列，开销与自旋锁同级。
//! 注意：中断上下文（IF=0）不能调用 [`Mutex::lock`]，否则挂起后无人调度。
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::sync::waitqueue::WaitQueue;

/// 睡眠式互斥量。
pub struct Mutex<T> {
    locked: AtomicBool,
    /// 等锁线程（持有者 `unlock` 时唤醒一个）。
    waiters: WaitQueue,
    data: UnsafeCell<T>,
}

// SAFETY: 数据只能通过 guard 访问，guard 保证任意时刻只有一个持有者。
unsafe impl<T: Send> Sync for Mutex<T> {}
// SAFETY: 持有所有权即可跨线程迁移；内部无指向自身栈的指针。
unsafe impl<T: Send> Send for Mutex<T> {}

impl<T> Mutex<T> {
    /// 创建互斥量（const，可用于静态初始化）。
    pub const fn new(value: T) -> Self {
        Mutex {
            locked: AtomicBool::new(false),
            waiters: WaitQueue::new(),
            data: UnsafeCell::new(value),
        }
    }

    /// 获取锁；已被占用时挂起当前线程直到持有者释放。
    pub fn lock(&self) -> MutexGuard<'_, T> {
        loop {
            if self.try_acquire() {
                return MutexGuard { mutex: self };
            }
            // 先登记再复查：持有者若在「我们的复查」之前释放，
            // 我们会在 wait_until 内部看到 locked == false 直接返回，
            // 不会错过唤醒。
            self.waiters
                .wait_until(|| !self.locked.load(Ordering::Acquire));
        }
    }

    /// 尝试获取锁；已被占用时立即返回 None。
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        self.try_acquire().then_some(MutexGuard { mutex: self })
    }

    /// 消费互斥量，取出内部数据（要求无其它引用）。
    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }

    fn try_acquire(&self) -> bool {
        self.locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    fn unlock(&self) {
        // 顺序：先置空闲，再唤醒。反过来会让被唤醒者看到「仍是锁定」
        // 而重新睡下，破坏本次唤醒。
        self.locked.store(false, Ordering::Release);
        self.waiters.wake_one();
    }
}

/// 互斥量的 RAII guard：Drop 时释放并唤醒一个等待者。
pub struct MutexGuard<'a, T> {
    mutex: &'a Mutex<T>,
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: guard 存在期间本线程是唯一持有者
        unsafe { &*self.mutex.data.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: 同上，且我们拥有唯一的可变访问权
        unsafe { &mut *self.mutex.data.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.unlock();
    }
}

// SAFETY: guard 借用的互斥量同一时间只被一个线程持有。
unsafe impl<T: Send> Send for MutexGuard<'_, T> {}
