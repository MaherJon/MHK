//! 有界消息通道：微内核服务的通信端点。
//!
//! 阻塞语义：通道满/空时发送方/接收方挂起（登记到对应等待队列后
//! 调用调度器 `block_current`），对端操作成功时唤醒一个等待者。
//! 定时语义：`send_timeout`/`receive_timeout` 在挂起前额外向调度器
//! 登记截止节拍，到期由时钟中断唤醒。
//! 载荷语义：小消息内联（随消息复制），大消息用 [`Payload::Shared`]
//! 传递共享帧句柄——跨任务不复制字节。
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::ipc::shared::SharedBuf;
use crate::sync::spinlock::SpinLock;
use crate::sync::waitqueue::WaitQueue;
use crate::task::scheduler;

/// 消息载荷。
#[derive(Debug, Clone)]
pub enum Payload {
    /// 内联载荷：随消息复制到堆上的一小段字节。
    Inline(Vec<u8>),
    /// 共享帧载荷：传递引用计数句柄，收发双方看到同一块内存。
    Shared(SharedBuf),
}

impl Payload {
    /// 载荷长度（字节）。
    pub fn len(&self) -> usize {
        match self {
            Payload::Inline(bytes) => bytes.len(),
            Payload::Shared(buf) => buf.len(),
        }
    }

    /// 载荷是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 只读字节视图（两种载荷统一访问）。
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Payload::Inline(bytes) => bytes,
            Payload::Shared(buf) => buf.as_slice(),
        }
    }
}

/// 一条 IPC 消息。
#[derive(Debug, Clone)]
pub struct Message {
    /// 发送方标识（0 = 内核 / bootstrap）。
    pub sender: u64,
    /// 消息载荷。
    pub payload: Payload,
}

impl Message {
    /// 从字节切片构造内联消息（载荷被复制一次）。
    pub fn from_bytes(sender: u64, data: &[u8]) -> Self {
        Message {
            sender,
            payload: Payload::Inline(Vec::from(data)),
        }
    }

    /// 用共享帧块构造消息：句柄按值移入，数据零拷贝。
    pub fn from_shared(sender: u64, buf: SharedBuf) -> Self {
        Message {
            sender,
            payload: Payload::Shared(buf),
        }
    }

    /// 载荷只读视图。
    pub fn payload_bytes(&self) -> &[u8] {
        self.payload.as_bytes()
    }

    /// 载荷长度。
    pub fn payload_len(&self) -> usize {
        self.payload.len()
    }
}

/// 有界 FIFO 通道，解耦消息的发送方与接收方。
///
/// 状态被拆成三部分：消息队列一把锁，收发两侧的等待队列各自独立。
/// 分离而不是塞进同一把锁，是为了避免「持有队列锁时再去拿等待队列锁」
/// 的嵌套顺序问题——两侧互不嵌套，加锁顺序天然无环。
pub struct Channel {
    name: &'static str,
    capacity: usize,
    /// 消息队列（只含数据本身）。
    queue: SpinLock<VecDeque<Message>>,
    /// 阻塞在「通道已满」上的发送方。
    send_waiters: WaitQueue,
    /// 阻塞在「通道为空」上的接收方。
    recv_waiters: WaitQueue,
}

impl Channel {
    /// 创建名为 `name`、容量为 `capacity` 的通道。
    pub fn new(name: &'static str, capacity: usize) -> Self {
        Channel {
            name,
            capacity,
            queue: SpinLock::new(VecDeque::new()),
            send_waiters: WaitQueue::new(),
            recv_waiters: WaitQueue::new(),
        }
    }

    /// 通道名称。
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// 阻塞发送：通道已满时挂起，直到有空间或被 [`Self::kick`] 唤醒。
    pub fn send(&self, message: Message) {
        let mut message = message;
        loop {
            match self.push_message(message) {
                Ok(()) => return,
                Err(rejected) => {
                    message = rejected;
                    self.send_waiters.wait_until(|| self.has_space());
                }
            }
        }
    }

    /// 阻塞接收：通道为空时挂起，直到有消息或被 [`Self::kick`] 唤醒。
    pub fn receive(&self) -> Message {
        loop {
            if let Some(message) = self.take_message() {
                return message;
            }
            self.recv_waiters.wait_until(|| !self.is_empty());
        }
    }

    /// 以当前线程为发送方，阻塞发送一段字节。
    ///
    /// 消息自带 `sender` 字段，接收方据此知道是谁发的（微内核里
    /// 身份即权限的最小来源）。
    pub fn send_from_current(&self, data: &[u8]) {
        self.send(Message::from_bytes(scheduler::current_id().0, data));
    }

    /// 定时接收：最多等 `max_ticks` 个时钟节拍，超时返回 None。
    pub fn receive_timeout(&self, max_ticks: u64) -> Option<Message> {
        if max_ticks == 0 {
            return self.try_receive();
        }
        let deadline = scheduler::ticks().saturating_add(max_ticks);
        loop {
            if let Some(message) = self.take_message() {
                return Some(message);
            }
            let ready = self
                .recv_waiters
                .wait_until_deadline(deadline, || !self.is_empty());
            if ready {
                continue;
            }
            if scheduler::ticks() >= deadline {
                // 到期：再试一次（消息可能在闹钟之后才落地）
                return self.take_message();
            }
            // 未满足且未到期：虚假唤醒，重新登记
        }
    }

    /// 定时发送：最多等 `max_ticks` 个时钟节拍，超时把消息原样退回。
    pub fn send_timeout(&self, message: Message, max_ticks: u64) -> Result<(), Message> {
        if max_ticks == 0 {
            return self.try_send(message);
        }
        let deadline = scheduler::ticks().saturating_add(max_ticks);
        let mut message = message;
        loop {
            match self.push_message(message) {
                Ok(()) => return Ok(()),
                Err(rejected) => message = rejected,
            }
            let ready = self
                .send_waiters
                .wait_until_deadline(deadline, || self.has_space());
            if ready {
                continue;
            }
            if scheduler::ticks() >= deadline {
                return self.try_send(message);
            }
        }
    }

    /// 非阻塞发送：通道已满时原样退回消息。
    pub fn try_send(&self, message: Message) -> Result<(), Message> {
        self.push_message(message)
    }

    /// 非阻塞接收：通道为空时返回 None。
    pub fn try_receive(&self) -> Option<Message> {
        self.take_message()
    }

    /// 挂起当前线程直到通道非空（但**不**取出消息）。
    ///
    /// 与 [`Self::receive`] 的区别：被「非消息事件」（如按键中断）
    /// 唤醒时直接返回，让调用方循环重查其它事件源。
    /// 返回时只保证「可能非空」，不保证一定有消息。
    pub fn wait_for_message(&self) {
        if self.is_empty() {
            self.recv_waiters.wait_until(|| !self.is_empty());
        }
    }

    /// 唤醒所有等待者（用于键盘中断等外部事件通知）。
    ///
    /// 等待者醒来后重查自己的条件，不满足则重新登记挂起。
    pub fn kick(&self) {
        self.send_waiters.wake_all();
        self.recv_waiters.wake_all();
    }

    /// 入队一条消息；成功则唤醒一个接收方，满则原样退回。
    fn push_message(&self, message: Message) -> Result<(), Message> {
        {
            let mut queue = self.queue.lock();
            if queue.len() >= self.capacity {
                return Err(message);
            }
            queue.push_back(message);
        } // 先放锁再唤醒：被唤醒方立刻去抢同一把锁只会白自旋
        self.recv_waiters.wake_one();
        Ok(())
    }

    /// 出队一条消息；成功则唤醒一个发送方（腾出的空位可能正是它等的）。
    fn take_message(&self) -> Option<Message> {
        let message = {
            let mut queue = self.queue.lock();
            queue.pop_front()?
        };
        self.send_waiters.wake_one();
        Some(message)
    }

    fn has_space(&self) -> bool {
        self.queue.lock().len() < self.capacity
    }

    /// 当前积压消息数。
    pub fn len(&self) -> usize {
        self.queue.lock().len()
    }

    /// 通道是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 阻塞的发送方数量（诊断用）。
    pub fn send_waiter_count(&self) -> usize {
        self.send_waiters.len()
    }

    /// 阻塞的接收方数量（诊断用）。
    pub fn recv_waiter_count(&self) -> usize {
        self.recv_waiters.len()
    }
}
