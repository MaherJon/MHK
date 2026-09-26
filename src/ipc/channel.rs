//! 有界消息通道：微内核服务的通信端点。
//!
//! TODO: 阻塞语义（发送方/接收方挂起到等待队列，由调度器唤醒）、
//!       全局通道注册表、权限校验。
use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::sync::spinlock::SpinLock;

/// 一条 IPC 消息。
#[derive(Debug, Clone)]
pub struct Message {
    /// 发送方标识（0 = 内核）。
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

/// 有界 FIFO 通道，解耦消息的发送方与接收方。
pub struct Channel {
    name: &'static str,
    capacity: usize,
    queue: SpinLock<VecDeque<Message>>,
}

impl Channel {
    /// 创建名为 `name`、容量为 `capacity` 的通道。
    pub fn new(name: &'static str, capacity: usize) -> Self {
        Channel {
            name,
            capacity,
            queue: SpinLock::new(VecDeque::new()),
        }
    }

    /// 通道名称。
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// 发送消息；通道已满时原样退回消息。
    pub fn send(&self, message: Message) -> Result<(), Message> {
        let mut queue = self.queue.lock();
        if queue.len() >= self.capacity {
            // TODO: 阻塞发送 —— 将发送线程挂入等待队列
            return Err(message);
        }
        queue.push_back(message);
        Ok(())
    }

    /// 非阻塞接收：通道为空时返回 None。
    pub fn try_receive(&self) -> Option<Message> {
        self.queue.lock().pop_front()
    }

    /// 当前积压消息数。
    pub fn len(&self) -> usize {
        self.queue.lock().len()
    }

    /// 通道是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
