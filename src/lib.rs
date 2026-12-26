//! MHK（MAHE Kernel）—— 一个用 Rust 编写的 x86_64 微内核框架。
//!
//! 架构总览：
//! - `arch`     ：GDT / IDT / 中断控制器等 CPU 相关设施
//! - `memory`   ：物理帧分配、页表管理、内核堆
//! - `sync`     ：自旋锁等同步原语
//! - `task`     ：线程对象与轮转调度器
//! - `process`  ：进程对象（独立地址空间）
//! - `ipc`      ：基于消息传递的 Channel（微内核服务间通信）
//! - `syscall`  ：`int 0x80` 系统调用入口与分发（用户态陷入内核）
//! - `linux`    ：Linux ABI 兼容层（`syscall` 入口 + Linux 编号，跑真实 glibc）
//! - `server`   ：运行在消息循环上的服务（示例：控制台服务）
//! - `agent`    ：内核态 agent 运行时（调度/生命周期/字节码执行/状态维护）
//! - `vfs`      ：只读 ramfs 与每进程 fd 表（目录项、设备节点、`open/read/...`）
//! - `utils`    ：日志与 panic 处理
#![no_std]
#![allow(non_snake_case)] // crate 名 MHK_kernel 由项目固定
#![feature(abi_x86_interrupt)]
#![feature(alloc_error_handler)]

extern crate alloc;

pub mod agent;
pub mod arch;
pub mod ipc;
pub mod linux;
pub mod memory;
pub mod process;
pub mod server;
pub mod sync;
pub mod syscall;
pub mod task;
pub mod utils;
pub mod vfs;
