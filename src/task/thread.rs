//! 内核线程对象。
//! 线程标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ThreadId(pub u64);

/// 线程生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    /// 在就绪队列中等待调度。
    Ready,
    /// 正在 CPU 上执行。
    Running,
    /// 等待事件（如 IPC 消息到达）。
    Blocked,
    /// 已结束。
    Terminated,
}

/// 内核线程。
///
/// TODO: 分配独立内核栈并保存寄存器上下文（rip/rsp/rflags 等），
///       由调度器执行真正的上下文切换。
#[derive(Debug, Clone, Copy)]
pub struct Thread {
    pub id: ThreadId,
    pub name: &'static str,
    pub state: ThreadState,
    /// 线程入口函数。
    pub entry: fn(),
}

impl Thread {
    pub const fn new(id: ThreadId, name: &'static str, entry: fn()) -> Self {
        Thread {
            id,
            name,
            state: ThreadState::Ready,
            entry,
        }
    }
}
