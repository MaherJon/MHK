//! 通用等待队列：阻塞式同步原语的公共基石。
//!
//! 通道、睡眠式 Mutex 等原语都需要同一套语义：「条件不满足就登记并
//! 挂起，条件可能满足时唤醒一个/全部」。这里把它收敛成一处，避免每个
//! 原语各写一遍登记表。
//!
//! 语义约定（与调度器 [`block_current`]/[`wake`] 配合）：
//! - [`WaitQueue::wait_until`] 返回时**不保证**条件已满足：可能被
//!   `kick`、超时等「非本队列事件」唤醒，调用方必须重查条件并循环；
//! - 登记发生在条件复查**之前**，且 `wake` 先于 `block_current` 到达时
//!   由调度器 `pending_wakes` 记账，两端竞争不会丢唤醒；
//! - 唤醒方只负责把线程放入就绪队列；若被唤醒方实际上还在跑（尚未
//!   挂起），残留登记由它自己在返回时 [`WaitQueue::cancel`] 兜底。
use alloc::collections::VecDeque;

use crate::sync::spinlock::SpinLock;
use crate::task::scheduler;
use crate::task::thread::ThreadId;

/// 线程等待队列（FIFO 登记）。
///
/// 与中断处理器共享队列时必须关中断加锁：等待者可能在任意上下文中被
/// 唤醒（例如键盘中断 `kick`），线程侧持锁时被抢占会让中断侧自旋死锁。
pub struct WaitQueue {
    waiters: SpinLock<VecDeque<ThreadId>>,
}

impl WaitQueue {
    /// 创建空等待队列（const，可用于静态初始化）。
    pub const fn new() -> Self {
        WaitQueue {
            waiters: SpinLock::new(VecDeque::new()),
        }
    }

    /// 登记一个线程（重复登记无副作用）。
    pub fn register(&self, id: ThreadId) {
        let mut waiters = self.waiters.lock_irqsave();
        if !waiters.contains(&id) {
            waiters.push_back(id);
        }
    }

    /// 撤销登记（幂等）。
    pub fn cancel(&self, id: ThreadId) {
        self.waiters.lock_irqsave().retain(|&x| x != id);
    }

    /// 挂起当前线程直到 `ready` 返回 true（可能虚假唤醒）。
    ///
    /// 顺序很关键：先登记、再复查条件。若条件已满足（唤醒方在我们
    /// 登记之后、复查之前完成了「改状态 + 唤醒」），就撤销登记直接
    /// 返回，不会白睡一轮。
    pub fn wait_until<F: FnMut() -> bool>(&self, mut ready: F) {
        let me = scheduler::current_id();
        self.register(me);
        if ready() {
            self.cancel(me);
            return;
        }
        scheduler::block_current();
        // 常规路径下唤醒方已弹出登记；`kick`/超时等路径可能留下残项
        self.cancel(me);
    }

    /// 定时版本的 [`Self::wait_until`]：到 `deadline` 节拍仍未满足则
    /// 返回 false（到期由调度器睡眠队列唤醒）。
    pub fn wait_until_deadline<F: FnMut() -> bool>(&self, deadline: u64, mut ready: F) -> bool {
        let me = scheduler::current_id();
        self.register(me);
        if ready() {
            self.cancel(me);
            return true;
        }
        // 两条唤醒源（队列变化 / 时钟到期）都在挂起前登记
        scheduler::sleep_until(deadline);
        scheduler::block_current();
        scheduler::cancel_sleep();
        self.cancel(me);
        ready()
    }

    /// 唤醒一个等待者；队列为空返回 false。
    pub fn wake_one(&self) -> bool {
        let id = self.waiters.lock_irqsave().pop_front();
        match id {
            Some(id) => {
                scheduler::wake(id);
                true
            }
            None => false,
        }
    }

    /// 唤醒全部等待者，返回唤醒数量。
    ///
    /// 用于「无队列语义的事件」（如按键中断）：等待者醒来后重查条件，
    /// 不满足会重新登记。
    pub fn wake_all(&self) -> usize {
        let ids: VecDeque<ThreadId> = self.waiters.lock_irqsave().drain(..).collect();
        let count = ids.len();
        for id in ids {
            scheduler::wake(id);
        }
        count
    }

    /// 当前登记数（诊断用）。
    pub fn len(&self) -> usize {
        self.waiters.lock_irqsave().len()
    }

    /// 队列是否为空（诊断用）。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}
