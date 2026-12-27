//! MHK AArch64 引导内核（真机 bring-up 阶段）。
//!
//! 与 x86_64 内核（仓库根目录的 `src/`）并行存在：本包只承担「在 QEMU `virt`
//! 与小米 Redmi Note 5A（`ugglite` / MSM8937）上把内核跑起来、再把屏幕点亮」
//! 这一段，子系统（调度、VFS、IPC）等真机跑通后再逐步搬过来。
//!
//! 输出通道的顺序很讲究：手机上 debug UART 要焊线，**屏幕是唯一可见的输出**，
//! 所以先静默完成 MMU 与设备树解析，再按平台起串口（有 PL011 才碰），最后
//! 把帧缓冲上的文本终端接成日志 sink，之后所有日志在屏幕上都能看到。
#![no_std]
#![no_main]
// 探针构建（feature = "probe"）只执行 PSCI 复位，其余模块与导入整体闲置
#![cfg_attr(feature = "probe", allow(dead_code, unused_imports))]

use core::arch::global_asm;

mod arch;
mod console;
mod fdt;

use arch::{exceptions, fb, mmu, serial, timer};

// 启动汇编（Image 头 + 向量表）必须随 crate 一起汇编进镜像。
global_asm!(include_str!("boot.S"));

/// 自检通过后等多久自动复位（真机自保，防止停在黑屏状态）。
const SAFETY_RESET_SECS: u64 = 30;

#[unsafe(no_mangle)]
pub extern "C" fn kmain() -> ! {
    // 0. 黑匣子先就位：手机上唯一能事后取证的通道是 DRAM 里的日志。
    //    日志区取设备树里 splash 保留区的尾部，必须在任何危险动作之前确定。
    match fdt::Fdt::new(arch::dtb_ptr()) {
        Some(fdt) => {
            let info = fdt.scan();
            arch::blackbox::set_from_splash(info.splash.map(|(_, base, size)| (base, size)));
            arch::blackbox::reset("MHK aarch64 entry");
            arch::blackbox::write_fmt(format_args!(
                "dtb={:#x} memory={:?} splash={:?} psci={:?}\n",
                arch::dtb_ptr(),
                info.memory,
                info.splash,
                info.psci_method
            ));
            // 复位指令必须和设备树的 PSCI conduit 一致，选错会触发未定义异常
            arch::psci::set_conduit(info.psci_method);
        }
        None => arch::blackbox::reset("MHK aarch64 entry (no valid fdt)"),
    }

    // 最小探针（feature = "probe"）：不碰 MMU、显示、串口，只验证引导器是否
    // 真的把控制权交给了内核——3 秒后复位（看门狗兜底），自动重启回 Android
    // 即为阳性；日志留在黑匣子里供 /dev/mem 取证。
    #[cfg(feature = "probe")]
    {
        // 探针也要有输出：串口后端由特性决定（真机 = UART DM），屏幕此时不可用
        console::init(cfg!(feature = "uart-dm"));
        log::info!("probe: kmain reached, resetting in 3 s");
        arch::psci::reset_after_ms(3000);
    }

    #[cfg(not(feature = "probe"))]
    regular_main()
}

fn regular_main() -> ! {
    // 1. MMU：恒等映射设备区与内存区。这一步之前没有任何输出手段
    mmu::init();

    // 2. 设备树：内存布局、debug 串口、LK 连续 splash 帧缓冲都在这里
    let fdt = fdt::Fdt::new(arch::dtb_ptr());
    let info = fdt.as_ref().map(|fdt| fdt.scan());
    // 只有 QEMU 这类平台会给出 PL011 的 stdout-path；真机没有，绝不能碰 PL011
    let has_pl011 = info
        .as_ref()
        .and_then(|info| info.stdout_path)
        .map(|path| path.contains("pl011"))
        .unwrap_or(false);
    let splash = info
        .as_ref()
        .and_then(|info| info.splash.map(|(_, base, size)| (base, size)));

    // 3. 输出通道：串口（QEMU 用 PL011；真机用 feature "uart-dm" 走 UART DM）+ 屏幕终端
    if has_pl011 {
        serial::init_pl011();
    }
    console::init(has_pl011 || cfg!(feature = "uart-dm"));
    match splash {
        Some((base, size)) => fb::bringup(base, size),
        None => log::warn!("fb: no splash region; 屏幕需要自己初始化 MDSS"),
    }

    // 4. 到这里日志才同时可见（屏幕/串口），先复核 MMU 真的开了，再补记现场
    if !mmu::is_enabled() {
        log::error!("mmu: SCTLR_EL1.M still clear after init");
        arch::halt();
    }
    let midr = arch::midr();
    log::info!("MHK microkernel (aarch64) booting");
    log::info!(
        "cpu: implementer {:#04x} part {:#05x} (MIDR {:#x}), running at EL{}",
        (midr >> 16) & 0xff,
        (midr >> 4) & 0xfff,
        midr,
        arch::current_el()
    );
    log::info!("mmu: on (identity 4 GiB, TTBR0 {:#x})", mmu::ttbr0());
    log::info!(
        "console: serial={} screen={}",
        has_pl011,
        fb::console_ready()
    );
    log::info!("dtb: bootloader passed {:#x}", arch::dtb_ptr());
    if arch::blackbox::base() != 0 {
        log::info!("blackbox: log at {:#x}", arch::blackbox::base());
    }
    let boot_sctlr = arch::boot_sctlr();
    log::info!(
        "boot: SCTLR_EL1 {boot_sctlr:#x} (was M={} C={} I={})",
        (boot_sctlr & 1),
        (boot_sctlr >> 2) & 1,
        (boot_sctlr >> 12) & 1
    );

    match info.as_ref() {
        Some(info) => {
            match info.memory {
                Some((base, size)) => {
                    log::info!("fdt: memory {base:#x} + {} MiB", size / (1024 * 1024))
                }
                None => log::warn!("fdt: no /memory node"),
            }
            if let Some(path) = info.stdout_path {
                log::info!("fdt: stdout-path {path}");
            }
            if let Some(args) = info.bootargs
                && !args.is_empty()
            {
                log::info!("fdt: bootargs {args}");
            }
            for (name, base, size) in &info.reserved[..info.reserved_len] {
                log::info!(
                    "fdt: reserved {} {base:#x} + {} KiB",
                    name.unwrap_or("?"),
                    size / 1024
                );
            }
            match info.splash {
                Some((name, base, size)) => log::info!(
                    "fdt: splash framebuffer {name} @ {base:#x} ({} KiB)",
                    size / 1024
                ),
                None => log::warn!("fdt: no splash region"),
            }
        }
        None => log::warn!("fdt: no valid device tree at {:#x}", arch::dtb_ptr()),
    }

    // 5. generic timer：频率必须非零，计数器必须真的在走
    let freq = timer::frequency();
    if freq == 0 {
        log::error!("timer: CNTFRQ_EL0 is 0");
        arch::halt();
    }
    let start = timer::counter();
    let deadline = start + freq / 100; // 约 10 ms
    let mut spins = 0u32;
    while timer::counter() < deadline {
        spins += 1;
        if spins > 100_000_000 {
            fail("timer: counter stuck");
        }
    }
    log::info!(
        "timer: {} Hz, counter {start} -> {} (+{} ticks)",
        freq,
        timer::counter(),
        timer::counter() - start
    );

    // 6. 异常向量：BRK 打一发，验证「向量表 -> 保存现场 -> eret 返回」闭环
    if !exceptions::brk_selftest() {
        fail("exceptions: brk did not round-trip");
    }
    log::info!("exceptions: brk round-trip ok");

    // 7. 光栅化自检：屏幕终端画的字必须真的按点阵落到像素上
    if !fb::selftest() {
        fail("fb: rasterizer selftest failed");
    }
    log::info!("fb: rasterizer selftest ok");

    // 8. 自保：真机一旦停在内核里，设备看起来就跟变砖一样（黑屏、只能长按电源）。
    //    这里主动 PSCI 复位，让设备自己重启回 Android。屏幕正常时这段时间足够
    //    把日志看完；等屏幕路径确认可用后，把 SAFETY_RESET_SECS 调大或去掉。
    log::info!("kernel alive; safety net armed");
    arch::psci::reset_after_ms(SAFETY_RESET_SECS * 1000)
}

/// 自检失败：先打日志，等几秒再复位（真机不要停在黑屏状态）。
fn fail(reason: &str) -> ! {
    log::error!("{reason}");
    log::error!("resetting in 3 s (PSCI SYSTEM_RESET)");
    arch::psci::reset_after_ms(3000)
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // panic 可能发生在 logger 之外，两个 sink 都直接写，不依赖 log
    // SAFETY: 串口后端只做输出
    console::write_serial_fmt(format_args!("[PANIC] {info}\n"));
    fb::console_write_fmt(format_args!("[PANIC] {info}\n"));
    // 真机上宁可重启回 Android，也不要停在黑屏
    arch::psci::reset_after_ms(3000)
}
