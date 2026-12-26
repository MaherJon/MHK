//! MHK（MAHE Kernel）微内核入口。
//!
//! 启动顺序：日志 -> 架构层(GDT/IDT/PIC) -> 内存(帧/页表/堆)
//!         -> 任务子系统 -> 进程子系统 -> 内核态 agent 运行时
//!         -> 注册服务为内核线程 -> IPC 演示
//!         -> 主循环（idle：按需调度 + 低功耗等待）。
#![no_std]
#![no_main]
#![allow(non_snake_case)] // crate 名 MHK_kernel 由项目固定

use MHK_kernel::{agent, arch, ipc, linux, memory, process, server, task, utils, vfs};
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

    // 2.1 Linux ABI 兼容层：打开 syscall 扩展并登记 LSTAR 入口
    //     （`int 0x80` 的 MHK ABI 不受影响，两条入口并存）
    linux::init();

    // 3. 内存：物理帧分配器 -> 页表 -> 内核堆
    memory::init(boot_info);

    // 3.5 帧缓冲终端：需要页表把 LFB(MMIO) 映射进内核高半区，
    //     失败则保持 VGA 文本回退（串口日志始终不受影响）
    utils::console::init_framebuffer();

    // 4. 任务子系统
    task::init();

    // 4.1 进程子系统（独立地址空间，为 ring3 用户进程提供隔离）
    process::init();

    // 4.1.1 只读 VFS：ramfs 节点表 + 每进程 fd 表（0/1/2 已由进程创建时安装）
    vfs::init();

    // 4.2 内核态 agent 运行时：agent 的调度、生命周期、指令执行与状态
    //     维护全部在内核里完成，启动自检不依赖任何用户态组件
    agent::init();

    // 5. 注册微内核服务（名字 + 权限位登进 IPC 注册表）
    server::init();

    // 6. 用户态程序：ramdisk 内容与其名字（`spawn` 系统调用的查找键）
    for (name, size) in process::ramdisk::entries() {
        log::info!("[ramdisk] {name}: {size} bytes");
    }

    // 6.1 控制台服务：以**用户态进程**运行，镜像来自 ramdisk（user/ 包产物）
    let (console_process, _) = process::spawn_by_name("console")
        .expect("ramdisk: missing `console` image (did `make user` succeed?)");
    log::info!(
        "console service running in ring3 (pid {}, image {} bytes)",
        console_process.id.0,
        process::ramdisk::CONSOLE_IMAGE.len()
    );

    // 6.2 交互外壳（用户态 init）：读键盘、按名字拉起其它用户程序
    let (shell_process, _) = process::spawn_by_name("shell")
        .expect("ramdisk: missing `shell` image (did `make user` succeed?)");
    log::info!(
        "shell (init) running in ring3 (pid {}, image {} bytes)",
        shell_process.id.0,
        process::ramdisk::SHELL_IMAGE.len()
    );

    // 6.2.1 Linux ABI 验收程序（可选特性）：主机 gcc 静态链接的 glibc 程序，
    //       走 `syscall` 指令 + Linux 系统调用编号，输出后以 0 退出
    #[cfg(feature = "linux-compat")]
    {
        let (glibc_process, _) = process::spawn_linux_by_name("glibc-hello")
            .expect("ramdisk: missing `glibc-hello` (did `make glibc-hello` succeed?)");
        log::info!(
            "glibc hello running via linux ABI (pid {}, image {} bytes)",
            glibc_process.id.0,
            process::ramdisk::GLIBC_HELLO_IMAGE.len()
        );

        // 6.2.2 第二个验收程序：glibc 的 open/read/fstat/isatty/readdir 走内核
        //       VFS + fd 表（/etc/motd、/etc 目录项、缺失路径的 ENOENT）
        let (filetest_process, _) = process::spawn_linux_by_name("glibc-filetest")
            .expect("ramdisk: missing `glibc-filetest` (did `make glibc-hello` succeed?)");
        log::info!(
            "glibc filetest running via linux ABI (pid {}, image {} bytes)",
            filetest_process.id.0,
            process::ramdisk::GLIBC_FILETEST_IMAGE.len()
        );
    }

    // 6.3 IPC 演示：内核按名字连接 console 通道并发送一条消息
    let console = ipc::registry::connect("console", ipc::registry::Rights::SEND)
        .expect("console channel not registered");
    console.send_from_current(b"Hello World (via IPC channel)");

    // 6.4 零拷贝演示：4 KiB 载荷只投递共享帧句柄，收发双方共用同一块内存
    if let Some(mut buf) = ipc::shared::SharedBuf::new(ipc::shared::BLOCK_SIZE) {
        const BANNER: &[u8] = b"zero-copy payload: 4 KiB shared frame, no bytes copied";
        if let Some(slice) = buf.as_mut_slice() {
            let n = BANNER.len();
            slice[..n].copy_from_slice(BANNER);
        }
        console.send(ipc::channel::Message::from_shared(0, buf));
    }

    // 6.4.1 内核态 agent 演示：worker/collector/pulse 三段字节码在内核里
    //       调度、通信、阻塞/唤醒并结束，全程不接触用户态
    agent::demo::start();

    // bootstrap 让出 CPU，立即调度用户态控制台消费消息
    task::scheduler::yield_now();

    // 6.5 自检（可选特性）：中断内抢占 / IPC 与同步原语
    #[cfg(feature = "preempt-selftest")]
    task::selftest::spawn_spinners();
    #[cfg(feature = "ipc-selftest")]
    ipc::selftest::run();
    // 6.6 微基准（可选特性）：syscall 往返与上下文切换开销
    #[cfg(feature = "bench")]
    task::bench::run();
    // 6.7 agent 微基准（可选特性）：字节码指令吞吐与量子调度开销
    #[cfg(feature = "bench")]
    agent::bench::run();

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
