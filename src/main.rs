//! MHK（MAHE Kernel）微内核入口。
//!
//! 启动顺序：日志 -> 架构层(GDT/IDT/PIC) -> 内存(帧/页表/堆)
//!         -> 任务子系统 -> 注册服务为内核线程 -> IPC 演示
//!         -> 主循环（idle：按需调度 + 低功耗等待）。
#![no_std]
#![no_main]
#![allow(non_snake_case)] // crate 名 MHK_kernel 由项目固定

use MHK_kernel::{arch, ipc, memory, process, server, task, utils};
use bootloader::bootinfo::BootInfo;

/// 内核入口。bootloader 0.9 以 `&'static BootInfo` 为参数跳转到该符号，
/// 故用 `export_name` 手工导出（edition 2024 下 `entry_point!` 宏
/// 生成的裸 `#[no_mangle]` 无法通过编译）。
#[unsafe(export_name = "_start")]
pub extern "C" fn _start(boot_info: &'static BootInfo) -> ! {
    kernel_main(boot_info)
}

fn kernel_main(boot_info: &'static BootInfo) -> ! {
    // 1. 日志设施（VGA + 串口）
    utils::logger::init();
    log::info!("MHK microkernel booting (x86_64, nightly-2026-04-01)");
    log::info!("Hello World");

    // 2. 架构层：GDT/TSS、IDT、PIC、开中断
    arch::x86_64::init();
    log::info!("arch initialized");

    // 3. 内存：物理帧分配器 -> 页表 -> 内核堆
    memory::init(boot_info);

    // 4. 任务子系统
    task::init();

    // 4.1 进程子系统（独立地址空间，为 ring3 用户进程提供隔离）
    process::init();

    // 5. 注册微内核服务（名字 + 权限位登进 IPC 注册表）
    server::init();

    // 6. 控制台服务：以**用户态进程**运行，镜像来自 ramdisk（user/ 包产物）
    let (console_process, console_thread) =
        process::spawn("console", process::ramdisk::CONSOLE_IMAGE);
    server::console_server::set_thread(console_thread);
    log::info!(
        "console service running in ring3 (pid {}, image {} bytes)",
        console_process.id.0,
        process::ramdisk::CONSOLE_IMAGE.len()
    );

    // 6.1 IPC 演示：内核按名字连接 console 通道并发送一条消息
    let console = ipc::registry::connect("console", ipc::registry::Rights::SEND)
        .expect("console channel not registered");
    console.send_from_current(b"Hello World (via IPC channel)");

    // 6.2 零拷贝演示：4 KiB 载荷只投递共享帧句柄，收发双方共用同一块内存
    if let Some(mut buf) = ipc::shared::SharedBuf::new(ipc::shared::BLOCK_SIZE) {
        const BANNER: &[u8] = b"zero-copy payload: 4 KiB shared frame, no bytes copied";
        if let Some(slice) = buf.as_mut_slice() {
            let n = BANNER.len();
            slice[..n].copy_from_slice(BANNER);
        }
        console.send(ipc::channel::Message::from_shared(0, buf));
    }

    // bootstrap 让出 CPU，立即调度用户态控制台消费消息
    task::scheduler::yield_now();

    // 6.5 自检（可选特性）：中断内抢占 / IPC 与同步原语
    #[cfg(feature = "preempt-selftest")]
    task::selftest::spawn_spinners();
    #[cfg(feature = "ipc-selftest")]
    ipc::selftest::run();

    // 7. 微内核主循环（idle 线程）：按需调度 + 低功耗等待
    log::info!(
        "kernel entering main loop (switches {}, ticks {})",
        task::scheduler::switch_count(),
        task::scheduler::ticks()
    );
    loop {
        task::scheduler::check_resched();
        task::scheduler::reclaim_dead();
        arch::x86_64::hlt();
    }
}
