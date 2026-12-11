//! 微内核 IPC：基于消息传递的服务间通信。
pub mod channel;
pub mod registry;
pub mod shared;

#[cfg(feature = "ipc-selftest")]
pub mod selftest;
