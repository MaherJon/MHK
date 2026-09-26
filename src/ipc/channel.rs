//! 有界消息通道：微内核服务的通信端点。
//!
//! 阻塞语义：通道满/空时发送方/接收方挂起（注册到对应等待队列后
//! 调用调度器 `block_current`），对端操作成功时唤醒一个等待者。
//! TODO: 全局通道注册表、权限校验、零拷贝消息传递。
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::sync::spinlock::SpinLock;
use crate::task::scheduler;
use crate::task::thread::ThreadId;

/// 一条 IPC 消息。
#[derive(Debug, Clone)]
pub struct Message {
    /// 发送方标识（0 = 内核 / bootstrap）。
    pub sender: u64,
    /// 消息载荷。
    pub payload: Vec<u8>,
}

impl Message {
    /// 从字节切片构造消息。
    pub fn from_bytes(sender: u64, data: &[u8]) -> Self {
        Message {
            sender,
            payload: Vec::from(data),
        }
    }
}

/// 通道内部状态（一把锁保护队列与两个等待队列）。
struct ChannelInner {
    queue: VecDeque<Message>,
    /// 阻塞在「通道已满」上的发送方。
    send_waiters: VecDeque<ThreadId>,
    /// 阻塞在「通道为空」上的接收方。
    recv_waiters: VecDeque<ThreadId>,
}

/// 有界 FIFO 通道，解耦消息的发送方与接收方。
pub struct Channel {
    name: &'static str,
    capacity: usize,
    inner: SpinLock<ChannelInner>,
}

impl Channel {
    /// 创建名为 `name`、容量为 `capacity` 的通道。
    pub fn new(name: &'static str, capacity: usize) -> Self {
        Channel {
            name,
            capacity,
            inner: SpinLock::new(ChannelInner {
                queue: VecDeque::new(),
                send_waiters: VecDeque::new(),
                recv_waiters: VecDeque::new(),
            }),
        }
    }

    /// 通道名称。
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// 阻塞发送：通道已满时挂起，直到有空间或被 [`Self::kick`] 唤醒。
    pub fn send(&self, message: Message) {
        loop {
            {
                let mut inner = self.inner.lock();
                if inner.queue.len() < self.capacity {
                    inner.queue.push_back(message);
                    // 先放锁再唤醒，避免被唤醒方立刻拿锁自旋
                    let to_wake = inner.recv_waiters.pop_front();
                    drop(inner);
                    if let Some(id) = to_wake {
                        scheduler::wake(id);
                    }
                    return;
                }
                inner.send_waiters.push_back(scheduler::current_id());
            }
            // 挂起；被唤醒后回到循环顶部重试
            scheduler::block_current();
            self.clear_waiter::<false>();
        }
    }

    /// 阻塞接收：通道为空时挂起，直到有消息或被 [`Self::kick`] 唤醒。
    pub fn receive(&self) -> Message {
        loop {
            {
                let mut inner = self.inner.lock();
                if let Some(m) = inner.queue.pop_front() {
                    let to_wake = inner.send_waiters.pop_front();
                    drop(inner);
                    if let Some(id) = to_wake {
                        scheduler::wake(id);
                    }
                    return m;
                }
                inner.recv_waiters.push_back(scheduler::current_id());
            }
            scheduler::block_current();
            self.clear_waiter::<true>();
        }
    }

    /// 非阻塞发送：通道已满时原样退回消息。
    pub fn try_send(&self, message: Message) -> Result<(), Message> {
        let mut inner = self.inner.lock();
        if inner.queue.len() >= self.capacity {
            return Err(message);
        }
        inner.queue.push_back(message);
        Ok(())
    }

    /// 非阻塞接收：通道为空时返回 None。
    pub fn try_receive(&self) -> Option<Message> {
        self.inner.lock().queue.pop_front()
    }

    /// 挂起当前线程直到通道非空（但**不**取出消息）。
    ///
    /// 与 [`Self::receive`] 的区别：被「非消息事件」（如按键中断）
    /// 唤醒时直接返回，让调用方循环重查其它事件源。
    /// 返回时只保证「可能非空」，不保证一定有消息。
    pub fn wait_for_message(&self) {
        {
            let mut inner = self.inner.lock();
            if !inner.queue.is_empty() {
                return;
            }
            inner.recv_waiters.push_back(scheduler::current_id());
        }
        scheduler::block_current();
        self.clear_waiter::<true>();
    }

    /// 唤醒所有等待者（用于键盘中断等外部事件通知）。
    ///
    /// 等待者醒来后重查自己的条件，不满足则重新登记挂起。
    pub fn kick(&self) {
        let ids: Vec<ThreadId> = {
            let mut inner = self.inner.lock();
            let send: Vec<ThreadId> = inner.send_waiters.drain(..).collect();
            let recv: Vec<ThreadId> = inner.recv_waiters.drain(..).collect();
            drop(inner);
            let mut ids = send;
            ids.extend(recv);
            ids
        };
        for id in ids {
            scheduler::wake(id);
        }
    }

    /// 清理本线程在等待队列中可能残留的登记（防重复 wake）。
    ///
    /// 常规路径下唤醒方已把我们的登记弹出；`kick`/键盘中断这类
    /// 「唤醒但不弹登记」的路径会留下残项，这里兜底清除。
    fn clear_waiter<const RECV: bool>(&self) {
        let me = scheduler::current_id();
        let mut inner = self.inner.lock();
        if RECV {
            inner.recv_waiters.retain(|&id| id != me);
        } else {
            inner.send_waiters.retain(|&id| id != me);
        }
    }

    /// 当前积压消息数。
    pub fn len(&self) -> usize {
        self.inner.lock().queue.len()
    }

    /// 通道是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
