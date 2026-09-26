//! 控制台输出服务：演示微内核「服务 = 消息循环」的形态。
//!
//! 其它任务（或用户进程）通过 `channel()` 拿到端点并发送消息，
//! 服务循环取出消息后写入控制台。
//! TODO: 移入独立地址空间的用户态进程，通过系统调用陷入内核。
use spin::Once;

use crate::ipc::channel::Channel;

const CHANNEL_NAME: &str = "console";
const CHANNEL_CAPACITY: usize = 64;

static CONSOLE_CHANNEL: Once<Channel> = Once::new();

/// 注册控制台服务。
pub fn init() {
    CONSOLE_CHANNEL.call_once(|| Channel::new(CHANNEL_NAME, CHANNEL_CAPACITY));
    log::info!("console-server registered (channel `{CHANNEL_NAME}`, capacity {CHANNEL_CAPACITY})");
}

/// 服务的公共端点：其它任务通过它发送请求。
pub fn channel() -> &'static Channel {
    CONSOLE_CHANNEL.get().expect("console server not initialized")
}

/// 服务循环的单次轮询：取空通道内消息并输出。
/// 当前由内核主循环代为调用（协作式多任务的最小形态）。
pub fn poll() {
    while let Some(message) = channel().try_receive() {
        match core::str::from_utf8(&message.payload) {
            Ok(text) => log::info!("[console-server] {}", text),
            Err(_) => log::info!(
                "[console-server] <{} binary bytes from sender {}>",
                message.payload.len(),
                message.sender
            ),
        }
    }
}

/// 服务线程入口：持续消费消息（未来作为独立用户态任务运行）。
/// 返回类型为 `()`，但内部永不返回。
pub fn service_main() {
    loop {
        poll();
        crate::arch::x86_64::hlt();
    }
}
