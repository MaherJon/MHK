//! 控制台输出服务：演示微内核「服务 = 消息循环」的形态。
//!
//! 服务以独立内核线程运行：空闲时挂起（等待通道消息或按键），
//! 有事件时被唤醒处理，处理完继续挂起。
//! TODO: 移入独立地址空间的用户态进程，通过系统调用陷入内核。
use spin::Once;

use crate::ipc::channel::Channel;
use crate::task::thread::ThreadId;

const CHANNEL_NAME: &str = "console";
const CHANNEL_CAPACITY: usize = 64;

static CONSOLE_CHANNEL: Once<Channel> = Once::new();
/// 服务线程标识（键盘中断据此唤醒服务）。
static SERVER_THREAD: Once<ThreadId> = Once::new();

/// 注册控制台服务。
pub fn init() {
    CONSOLE_CHANNEL.call_once(|| Channel::new(CHANNEL_NAME, CHANNEL_CAPACITY));
    log::info!("console-server registered (channel `{CHANNEL_NAME}`, capacity {CHANNEL_CAPACITY})");
}

/// 服务的公共端点：其它任务通过它发送请求。
pub fn channel() -> &'static Channel {
    CONSOLE_CHANNEL
        .get()
        .expect("console server not initialized")
}

/// 记录服务线程标识（内核在 spawn 之后调用）。
pub fn set_thread(id: ThreadId) {
    SERVER_THREAD.call_once(|| id);
}

/// 键盘中断调用：唤醒服务线程处理新按键 / 新消息。
pub fn wake_server() {
    if let Some(id) = SERVER_THREAD.get() {
        crate::task::scheduler::wake(*id);
    }
}

/// 服务线程入口：事件驱动消息循环。
///
/// 每轮先消费通道消息与键盘输入，无事可做则挂起等待
/// （发送方 `send` 或键盘中断会唤醒本线程）。
pub fn service_main() {
    log::info!("[console-server] service loop started");
    loop {
        // 1) 消费通道消息（非阻塞）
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
        // 2) 消费键盘输入（非阻塞）
        while let Some(c) = crate::arch::x86_64::interrupts::take_key() {
            log::info!("[console-server] key: {c}");
        }
        // 3) 无事可做：挂起，直到消息到达 / 按键唤醒
        channel().wait_for_message();
    }
}
