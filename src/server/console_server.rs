//! 控制台输出服务：演示微内核「服务 = 消息循环」的形态。
//!
//! 服务主体运行在**用户态进程**里（`user/` 包，经 ramdisk 的 ELF 装载）：
//! 它通过 `SYS_IPC_RECV` 收消息、`SYS_KEY_READ` 取按键、`SYS_WAIT` 挂起
//! 等待事件。内核侧只保留三件事——
//! - [`init`]：把 "console" 名字与权限登记到 IPC 注册表；
//! - [`set_thread`]：记住服务线程 id，供键盘中断定向唤醒；
//! - [`wake_server`]：按键到达时叫醒服务。
//!
//! 这样「谁能被中断唤醒」这一特权信息留在内核，服务逻辑全部下沉。
use spin::Once;

use crate::ipc::channel::Channel;
use crate::ipc::registry::{self, Rights};
use crate::task::thread::ThreadId;

const CHANNEL_NAME: &str = "console";
const CHANNEL_CAPACITY: usize = 64;

/// 服务线程标识（键盘中断据此唤醒服务）。
static SERVER_THREAD: Once<ThreadId> = Once::new();

/// 注册控制台服务（名字 + ACL 登记到 IPC 注册表）。
pub fn init() {
    let channel = registry::register(CHANNEL_NAME, CHANNEL_CAPACITY, Rights::ALL)
        .expect("console channel name already registered");
    log::info!(
        "[console-server] registered: name `{}`, capacity {}, {} pending",
        channel.name(),
        CHANNEL_CAPACITY,
        channel.len()
    );
}

/// 服务的公共端点：其它任务通过它发送请求。
pub fn channel() -> &'static Channel {
    registry::lookup(CHANNEL_NAME).expect("console server not initialized")
}

/// 记录服务线程标识（内核在派发用户线程之后调用）。
pub fn set_thread(id: ThreadId) {
    SERVER_THREAD.call_once(|| id);
}

/// 键盘中断调用：唤醒服务线程处理新按键 / 新消息。
pub fn wake_server() {
    if let Some(id) = SERVER_THREAD.get() {
        crate::task::scheduler::wake(*id);
    }
}
