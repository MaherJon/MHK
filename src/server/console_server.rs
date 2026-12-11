//! 控制台输出服务：演示微内核「服务 = 消息循环」的形态。
//!
//! 服务以独立内核线程运行：空闲时挂起（等待通道消息或按键），
//! 有事件时被唤醒处理，处理完继续挂起。
//! 通道通过命名注册表暴露：调用方只持有名字与权限，不直接拥有端点。
//! TODO: 移入独立地址空间的用户态进程，通过系统调用陷入内核。
use spin::Once;

use crate::ipc::channel::{Channel, Payload};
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
            match &message.payload {
                Payload::Inline(bytes) => match core::str::from_utf8(bytes) {
                    Ok(text) => log::info!("[console-server] {}", text),
                    Err(_) => log::info!(
                        "[console-server] <{} binary bytes from sender {}>",
                        bytes.len(),
                        message.sender
                    ),
                },
                // 零拷贝载荷：只打摘要，不搬运内容（数据仍在发送方的帧里）
                Payload::Shared(buf) => {
                    let bytes = buf.as_slice();
                    let preview = &bytes[..bytes.len().min(24)];
                    match core::str::from_utf8(preview) {
                        Ok(text) => log::info!(
                            "[console-server] zero-copy {} bytes from sender {} @ {:#x} (`{}`)",
                            buf.len(),
                            message.sender,
                            buf.addr(),
                            text
                        ),
                        Err(_) => log::info!(
                            "[console-server] zero-copy {} bytes from sender {} @ {:#x}",
                            buf.len(),
                            message.sender,
                            buf.addr()
                        ),
                    }
                }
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
