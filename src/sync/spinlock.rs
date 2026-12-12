//! 自旋锁：内核中最基础的互斥原语（忙等，不睡眠）。
//!
//! 采用 ticket lock（取号排队）：保证 FIFO 公平性，避免普通 test-and-set
//! 锁在高竞争下的饥饿与缓存一致性流量风暴。
//! TODO: MCS lock（每 CPU 自旋变量，进一步降低远端自旋的 cacheline 争用）。
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::instructions::interrupts;

/// ticket 自旋锁。
pub struct SpinLock<T> {
    /// 下一个发放的排队号。
    next_ticket: AtomicU64,
    /// 当前正在服务的排队号。
    now_serving: AtomicU64,
    data: UnsafeCell<T>,
}

// SAFETY: 数据只能通过 lock()/try_lock() 获得的 guard 访问，
// guard 保证互斥，因此只要 T 能跨线程传递（Send）就安全。
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    /// 创建自旋锁（const，可用于静态初始化）。
    pub const fn new(value: T) -> Self {
        SpinLock {
            next_ticket: AtomicU64::new(0),
            now_serving: AtomicU64::new(0),
            data: UnsafeCell::new(value),
        }
    }

    /// 加锁：取号后自旋等待叫号（FIFO 公平）。
    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        let ticket = self.next_ticket.fetch_add(1, Ordering::Relaxed);
        while self.now_serving.load(Ordering::Acquire) != ticket {
            core::hint::spin_loop();
        }
        SpinLockGuard { lock: self }
    }

    /// 尝试加锁；立即返回，不等待。
    ///
    /// 只有「无人持锁且无人排队」（发号 == 叫号）时才可能成功。ticket lock
    /// 的叫号只在 guard 释放时前进，因此该判断等价于「锁确实空闲」——不能
    /// 只看发号就 CAS：那样会在持锁者未释放时抢到号，导致真正的排队者
    /// 永远等不到叫号（日志的 try_lock 与其它路径的 lock 混用时曾触发）。
    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        let now = self.now_serving.load(Ordering::Acquire);
        if self.next_ticket.load(Ordering::Relaxed) != now {
            return None;
        }
        self.next_ticket
            .compare_exchange(now, now + 1, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| SpinLockGuard { lock: self })
    }

    /// 关中断加锁：保存原 IF 标志，guard 析构时恢复。
    ///
    /// 用于「线程上下文持有锁 + 中断处理器也访问同一锁」的场景，
    /// 单核下可彻底避免中断重入死锁；中断上下文中调用时（IF 已关）
    /// 等价于普通 lock()。
    pub fn lock_irqsave(&self) -> SpinLockGuardIrqSave<'_, T> {
        let irq_was_enabled = interrupts::are_enabled();
        if irq_was_enabled {
            interrupts::disable();
        }
        SpinLockGuardIrqSave {
            guard: core::mem::ManuallyDrop::new(self.lock()),
            irq_was_enabled,
        }
    }

    /// 关中断尝试加锁：成功时返回 [`SpinLockGuardIrqSave`]，失败立即
    /// 返回（并恢复原中断标志）。
    ///
    /// 与 [`lock_irqsave`](Self::lock_irqsave) 配对使用：若一方持锁时中断
    /// 仍开着，被时钟中断抢占后另一方用 `lock_irqsave` 自旋（IF=0）就会
    /// 单核死锁。日志路径的 `try_lock` 必须用这个版本。
    pub fn try_lock_irqsave(&self) -> Option<SpinLockGuardIrqSave<'_, T>> {
        let irq_was_enabled = interrupts::are_enabled();
        if irq_was_enabled {
            interrupts::disable();
        }
        match self.try_lock() {
            Some(guard) => Some(SpinLockGuardIrqSave {
                guard: core::mem::ManuallyDrop::new(guard),
                irq_was_enabled,
            }),
            None => {
                if irq_was_enabled {
                    interrupts::enable();
                }
                None
            }
        }
    }

    /// 是否处于锁定状态（仅用于诊断）。
    pub fn is_locked(&self) -> bool {
        self.now_serving.load(Ordering::Relaxed) != self.next_ticket.load(Ordering::Relaxed)
    }

    /// 消费锁，取出内部数据。
    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }
}

/// 自旋锁的 RAII guard：Drop 时叫下一个号（Release）。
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
        // 叫下一个号
        self.lock.now_serving.fetch_add(1, Ordering::Release);
    }
}

// SAFETY: guard 借用的锁在同一时间只可能被一个线程持有。
unsafe impl<T: Send> Send for SpinLockGuard<'_, T> {}

/// `lock_irqsave` 的 RAII guard：先释放锁，再恢复原中断标志。
pub struct SpinLockGuardIrqSave<'a, T> {
    guard: core::mem::ManuallyDrop<SpinLockGuard<'a, T>>,
    irq_was_enabled: bool,
}

impl<T> Deref for SpinLockGuardIrqSave<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for SpinLockGuardIrqSave<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

impl<T> Drop for SpinLockGuardIrqSave<'_, T> {
    fn drop(&mut self) {
        // 顺序必须是：先释放锁 -> 再开中断。
        // （若先开中断，中断处理器可能看到一把「已无人持有却无人叫号」的锁。）
        // SAFETY: guard 仅在此处释放一次（ManuallyDrop 防止字段二次析构）
        unsafe { core::mem::ManuallyDrop::drop(&mut self.guard) };
        if self.irq_was_enabled {
            interrupts::enable();
        }
    }
}

// SAFETY: 同 SpinLockGuard；中断标志由 guard 独占管理。
unsafe impl<T: Send> Send for SpinLockGuardIrqSave<'_, T> {}
