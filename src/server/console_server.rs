//! 控制台输出服务：演示微内核「服务 = 消息循环」的形态。
//!
//! 服务主体运行在**用户态进程**里（`user/` 包，经 ramdisk 的 ELF 装载）：
//! 它通过 `SYS_IPC_RECV` 收消息、`SYS_WAIT` 挂起等待通道事件。内核侧只
//! 保留「把 "console" 名字与权限登记到 IPC 注册表」这一件事，服务逻辑
//! 全部下沉到用户态。
//!
//! 键盘输入不经过本服务：按键队列由 shell（用户态 init）消费，见
//! [`crate::arch::x86_64::interrupts::wait_for_key`]。
use crate::ipc::channel::Channel;
use crate::ipc::registry::{self, Rights};

const CHANNEL_NAME: &str = "console";
const CHANNEL_CAPACITY: usize = 64;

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
