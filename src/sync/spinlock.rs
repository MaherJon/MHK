//! 自旋锁：内核中最基础的互斥原语（忙等，不睡眠）。
//!
//! 与 `spin` crate 的 `Mutex` 相比，这里实现了最小化的教学版本，
//! 供调度器 / IPC 等核心子系统使用。
//! TODO: ticket lock / MCS lock，降低高竞争下的缓存一致性流量；
//!       提供 `lock_irqsave` 以支持中断上下文安全。
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

/// 简单的 test-and-set 自旋锁。
pub struct SpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: 数据只能通过 lock()/try_lock() 获得的 guard 访问，
// guard 保证互斥，因此只要 T 能跨线程传递（Send）就安全。
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    /// 创建自旋锁（const，可用于静态初始化）。
    pub const fn new(value: T) -> Self {
        SpinLock {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(value),
        }
    }

    /// 加锁；若已被占用则自旋等待。
    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        while self.locked.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        SpinLockGuard { lock: self }
    }

    /// 尝试加锁；立即返回，不等待。
    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        if self.locked.swap(true, Ordering::Acquire) {
            None
        } else {
            Some(SpinLockGuard { lock: self })
        }
    }

    /// 是否处于锁定状态（仅用于诊断）。
    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }

    /// 消费锁，取出内部数据。
    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }
}

/// 自旋锁的 RAII guard：Drop 时自动释放。
pub struct SpinLockGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<T> Deref for SpinLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: guard 存在期间锁必然被本线程持有
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for SpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: 同上，且我们拥有唯一的可变访问权
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for SpinLockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

// SAFETY: guard 借用的锁在同一时间只可能被一个线程持有。
unsafe impl<T: Send> Send for SpinLockGuard<'_, T> {}
