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
#![cfg_attr(
    feature = "probe",
    allow(dead_code, unused_imports, unreachable_code)
)]
// 标定构建同理：标定完直接复位，后面的常规启动代码不会被执行
#![cfg_attr(feature = "calib", allow(unreachable_code))]
#![cfg_attr(feature = "bands", allow(unreachable_code))]
#![cfg_attr(feature = "canvas", allow(unreachable_code))]
#![cfg_attr(feature = "ruler", allow(unreachable_code))]
#![cfg_attr(feature = "mdpinfo", allow(unreachable_code))]

use core::arch::global_asm;

mod arch;
mod console;
mod fdt;

use arch::{exceptions, fb, mmu, serial, timer};

// 启动汇编（Image 头 + 向量表）必须随 crate 一起汇编进镜像。
global_asm!(include_str!("boot.S"));

/// 自检通过后等多久自动复位（真机自保，防止停在黑屏状态）。
const SAFETY_RESET_SECS: u64 = 30;

/// 阶段色块之间的停留时间。真机上一秒能看到的东西，靠这个间隔串成序列。
const STAGE_HOLD_MS: u64 = 400;

/// splash 保留区（live DTB 实测：0x90000000 + 20 MiB）。
/// 探针与阶段色块都用它——真机上没有串口，屏幕是唯一的进度条。
const SPLASH_BASE: u64 = 0x9000_0000;

/// 颜色标定（feature = "calib"）：把「写哪个值 → 屏幕显示什么」一次钉死。
///
/// 真机上出现过「写品红却显示纯蓝」的怪事，说明面板/帧缓冲的通道映射与假定
/// 不一致。这里只用整块刷色（与 stride 无关），每种颜色停 1.2 s，屏幕前的
/// 人（或录像）能逐个读出映射关系；最后用 1 Hz 白闪 10 次证明内核还活着、
/// 显示没有被冻住。
#[cfg(feature = "calib")]
fn color_calibration() -> ! {
    const STEPS: [(u32, &str); 9] = [
        (0x00ff_ffff, "白"),
        (0x00ff_0000, "红"),
        (0x0000_ff00, "绿"),
        (0x0000_00ff, "蓝"),
        (0x0000_ffff, "青"),
        (0x00ff_00ff, "品红"),
        (0x00ff_ff00, "黄"),
        (0x0000_0000, "黑"),
        // 再来一次品红：若它和上面的「品红」一致、却和「蓝」不同，说明通道是好的
        (0x00ff_00ff, "品红(复验)"),
    ];
    for (color, _name) in STEPS {
        fb::paint(SPLASH_BASE, color);
        timer::busy_wait_ms(1200);
    }
    // 1 Hz 白闪 10 次：验证「刷色」可以反复进行、显示没有在刷几次之后冻住
    for _ in 0..10 {
        fb::paint(SPLASH_BASE, 0x00ff_ffff);
        timer::busy_wait_ms(500);
        fb::paint(SPLASH_BASE, 0x0000_0000);
        timer::busy_wait_ms(500);
    }
    arch::psci::set_conduit(None);
    arch::psci::reset_after_ms(1000);
}

/// 刻度尺探针（feature = "ruler"）：自带刻度的取存区，不依赖任何位置假设。
///
/// 底色是 8 条 2.5 MiB 的彩色带（红/绿/蓝/青/品红/黄/深灰/橙），其上每隔
/// 256 KiB 打一条 1 KiB 白线，每 2 MiB 的位置加粗成 8 KiB。
/// 照片上读出：① 第一条白线在屏幕第几行 → 扫描起点；② 相邻白线间距 → stride；
/// ③ 背景色 → 落在哪条带（±2.5 MiB 无歧义）。三者同时唯一确定偏移。
#[cfg(feature = "ruler")]
fn ruler_probe() -> ! {
    const BYTES: usize = 20 * 1024 * 1024;
    const COLORS: [u32; 8] = [
        0x00ff_0000, // 红
        0x0000_ff00, // 绿
        0x0000_00ff, // 蓝
        0x0000_ffff, // 青
        0x00ff_00ff, // 品红
        0x00ff_ff00, // 黄
        0x0040_4000, // 深灰
        0x00ff_8000, // 橙
    ];
    fb::paint_bands(SPLASH_BASE, &COLORS);
    let mut at = 0usize;
    while at + 8192 < BYTES {
        // 每 2 MiB 一处加粗，方便在照片上数出「这是第几个大刻度」
        let width = if at % (2 * 1024 * 1024) == 0 { 8192 } else { 1024 };
        fb::paint_range(SPLASH_BASE, at, width, 0x00ff_ffff);
        at += 256 * 1024;
    }
    timer::busy_wait_ms(25000);
    arch::psci::set_conduit(None);
    arch::psci::reset_after_ms(1000);
}

/// 画布探针（feature = "canvas"）：把「可见帧」当作画布，验证偏移与 stride。
///
/// 依据：8 条带子测试里屏幕 95.2% 是绿（第 2 条带）、底部 4.8% 是蓝（第 3 条带），
/// 反算可见帧起点在取存区基址之后约 2.6 MB。这里把该窗口单独刷黑、周围留白：
/// - 屏幕上没有白边 → 偏移猜对了；
/// - 顶部有白边 → 偏移偏小（可见帧更靠后）；底部有白边 → 偏移偏大；
/// - 四角白方块就在屏幕四角、文字不斜 → stride 2160 正确；否则按偏移量反算真实 stride。
#[cfg(feature = "canvas")]
fn canvas_probe() -> ! {
    const FB_OFF: u64 = 0x0029_0000; /* 刻度尺反算值 */
    const STRIDE: usize = 2096; /* 刻度尺反算值：125.07 行 / 256 KiB */
    const FRAME: u64 = (STRIDE * 1280) as u64;

    let fb_base = SPLASH_BASE + FB_OFF;
    fb::paint(SPLASH_BASE, 0x00ff_ffff);
    fb::paint_range(SPLASH_BASE, FB_OFF as usize, FRAME as usize, 0x0000_0000);

    if let Some(mut canvas) = fb::Framebuffer::with_stride(fb_base, FRAME, 720, 1280, 3, STRIDE) {
        for (x, y) in [(0usize, 0usize), (680, 0), (0, 1240), (680, 1240)] {
            canvas.fill_rect(x, y, 40, 40, 0x00ff_ffff);
        }
        canvas.draw_str(180, 520, "MHK", 10, 0x00ff_ffff, 0);
        canvas.draw_str(60, 700, "720x1280 stride 2096", 3, 0x00ff_ffff, 0);
    }

    timer::busy_wait_ms(25000);
    arch::psci::set_conduit(None);
    arch::psci::reset_after_ms(1000);
}

/// MDP 寄存器探针（feature = "mdpinfo"）：从硬件寄存器里直接读出当前扫描源。
///
/// 之前的实测证明 LK 每启动一次，帧缓冲在 20 MiB 取存区里的位置都会变（动态分配），
/// 所以任何写死的偏移都会时灵时不灵。真正的答案在 MDP 的 SSPP 寄存器里：
/// - SRC0_ADDR(0x14) / CURRENT_SRC0_ADDR(0xA4) = 正在扫描的物理地址
/// - SRC_YSTRIDE0(0x24) = 行跨度、SRC_SIZE(0x00) = 宽高、SRC_FORMAT(0x30) = 像素格式
/// 基址与 SSPP 块偏移全部来自设备树（qcom,mdss_mdp@1a00000）。
/// 本探针把四个 SSPP 的原始寄存器值画到屏幕上，让我们看到真值后再接入终端。
#[cfg(feature = "mdpinfo")]
fn mdp_info_probe() -> ! {
    const MDSS: u64 = 0x1a00_000;
    const MDP_REG_OFF: u64 = 0x1000; // qcom,mdss-mdp-reg-offset
    const PIPES: [(&str, u64); 5] = [
        ("VIG0", 0x5000),
        ("RGB0", 0x15000),
        ("RGB1", 0x17000),
        ("DMA0", 0x25000),
        ("CURS0", 0x35000),
    ];
    // 寄存器相对 SSPP 块的偏移（mdss_mdp_hwio.h）
    const R_SRC_SIZE: u64 = 0x000;
    const R_SRC_XY: u64 = 0x008;
    const R_SRC0_ADDR: u64 = 0x014;
    const R_YSTRIDE0: u64 = 0x024;
    const R_SRC_FORMAT: u64 = 0x030;
    const R_CURRENT_SRC0: u64 = 0x0A4;

    let rd = |addr: u64| -> u32 {
        // SAFETY: MDSS 设备区在恒等映射内（本探针不关 MMU，启动真的从 LK 继承）
        unsafe { core::ptr::read_volatile(addr as *const u32) }
    };

    // 先把整块取存区刷成深蓝：只要屏幕亮着，背景一定可见
    fb::paint(SPLASH_BASE, 0x0020_0040);

    let hw_ver = rd(MDSS + MDP_REG_OFF);

    // 收集每个 pipe 的寄存器值，并挑出「地址落在 DRAM 内」的那个
    let mut chosen: Option<(u64, usize, usize, usize, usize)> = None; // (fb_base, w, h, stride, bpp)
    let mut lines: [([u8; 128], usize); 12] = [([0; 128], 0); 12];
    let mut line_count = 0usize;

    let push_str = |line: &mut ([u8; 128], usize), s: &str| {
        for b in s.as_bytes() {
            if line.1 < 128 {
                line.0[line.1] = *b;
                line.1 += 1;
            }
        }
    };
    let push_hex = |line: &mut ([u8; 128], usize), label: &str, val: u64| {
        push_str(line, label);
        let mut started = false;
        for shift in (0..16).rev() {
            let digit = (val >> (shift * 4)) & 0xf;
            if digit != 0 || started || shift == 0 {
                started = true;
                let ch = if digit < 10 { b'0' + digit as u8 } else { b'a' + digit as u8 - 10 };
                if line.1 < 128 {
                    line.0[line.1] = ch;
                    line.1 += 1;
                }
            }
        }
        if line.1 < 128 {
            line.0[line.1] = b' ';
            line.1 += 1;
        }
    };

    for (name, off) in PIPES {
        let base = MDSS + off;
        let size = rd(base + R_SRC_SIZE);
        let src0 = rd(base + R_SRC0_ADDR);
        let ystride = rd(base + R_YSTRIDE0);
        let fmt = rd(base + R_SRC_FORMAT);
        let cur = rd(base + R_CURRENT_SRC0);

        let w = (size & 0xffff) as u64;
        let h = (size >> 16) as u64;

        // 第一行：名字 + 宽高 + 源地址
        let mut line0 = ([0u8; 128], 0usize);
        push_str(&mut line0, name);
        push_hex(&mut line0, " ", w);
        push_hex(&mut line0, "x", h);
        push_hex(&mut line0, " @", src0 as u64);
        if line_count < 12 {
            lines[line_count] = line0;
            line_count += 1;
        }
        // 第二行：当前地址 + 行跨度 + 格式 + xy
        let xy = rd(base + R_SRC_XY);
        let mut line1 = ([0u8; 128], 0usize);
        push_hex(&mut line1, " cur=", cur as u64);
        push_hex(&mut line1, "ys=", ystride as u64);
        push_hex(&mut line1, "fm=", fmt as u64);
        push_hex(&mut line1, "xy=", xy as u64);
        if line_count < 12 {
            lines[line_count] = line1;
            line_count += 1;
        }

        // 地址落在 0x8000_0000..0xC000_0000 且宽高像样 → 认为它是活动 pipe
        if chosen.is_none()
            && src0 >= 0x8000_0000
            && src0 < 0xC000_0000
            && (size & 0xffff) >= 320
            && (size >> 16) >= 480
        {
            let bpp = ((fmt >> 9) & 0x3) as usize + 1;
            let w = (size & 0xffff) as usize;
            let h = (size >> 16) as usize;
            let yraw = (ystride & 0xffff) as usize;
            let stride = if yraw >= w { yraw } else if yraw >= 1 { yraw * bpp } else { w * bpp };
            chosen = Some((src0 as u64, w, h, stride, bpp));
        }
    }

    // 若有活动 pipe：用它算出的基址/stride/bpp 画黑底白字；否则只显示蓝色底
    if let Some((fb_base, w, h, stride, bpp)) = chosen {
        let frame_size = (stride * h) as u64;
        let mut canvas = fb::Framebuffer::with_stride(fb_base, frame_size, w, h, bpp, stride);
        // with_stride 返回 Option；直接取用
        if let Some(ref mut c) = canvas {
            c.fill(0x0000_0000);
            // 四角白块：证实我们算出的基址/stride 覆盖了整屏
            c.fill_rect(0, 0, 40, 40, 0x00ff_ffff);
            c.fill_rect(w.saturating_sub(40), 0, 40, 40, 0x00ff_ffff);
            c.fill_rect(0, h.saturating_sub(40), 40, 40, 0x00ff_ffff);
            c.fill_rect(w.saturating_sub(40), h.saturating_sub(40), 40, 40, 0x00ff_ffff);
            c.draw_str(20, 60, "MDPINFO", 4, 0x00ff_ffff, 0);
            let mut y = 180usize;
            for i in 0..line_count {
                let (buf, len) = &lines[i];
                if let Ok(s) = core::str::from_utf8(&buf[..*len]) {
                    c.draw_str(8, y, s, 2, 0x00ff_ffff, 0);
                }
                y += 30;
            }
            // 打印我们据此推导出的基址与 stride（便于反推真值）
            let mut line = ([0u8; 128], 0usize);
            push_hex(&mut line, "base=", fb_base);
            push_hex(&mut line, "stride=", stride as u64);
            push_hex(&mut line, "bpp=", bpp as u64);
            push_hex(&mut line, "hw=", hw_ver as u64);
            if let Ok(s) = core::str::from_utf8(&line.0[..line.1]) {
                c.draw_str(8, y + 20, s, 2, 0x00ff_ffff, 0);
            }
        }
    }

    timer::busy_wait_ms(25000);
    arch::psci::set_conduit(None);
    arch::psci::reset_after_ms(1000);
}

/// 分区探针（feature = "bands"）：把 20 MiB 取存区切成 8 条等宽带子分别染色。
///
/// 屏幕只出现其中一两种颜色、且分界位置固定，就能反算出 MDP 真实扫描起点相对
/// 取存区基址的偏移——这正是「整块刷色看得见、只刷一帧看不见」的原因。
#[cfg(feature = "bands")]
fn bands_probe() -> ! {
    const COLORS: [u32; 8] = [
        0x00ff_0000, // 1 红
        0x0000_ff00, // 2 绿
        0x0000_00ff, // 3 蓝
        0x0000_ffff, // 4 青
        0x00ff_00ff, // 5 品红
        0x00ff_ff00, // 6 黄
        0x00ff_ffff, // 7 白
        0x00ff_8000, // 8 橙
    ];
    fb::paint_bands(SPLASH_BASE, &COLORS);
    // 留足时间让人看清分界（标称 20 s，定时器若有偏差也够）
    timer::busy_wait_ms(20000);
    arch::psci::set_conduit(None);
    arch::psci::reset_after_ms(1000);
}

#[unsafe(no_mangle)]
pub extern "C" fn kmain() -> ! {
    // 颜色标定（feature = "calib"）：只写屏，不碰设备树/MMU/串口，标定完自动复位
    #[cfg(feature = "calib")]
    {
        color_calibration();
    }

    // 分区探针（feature = "bands"）：量出 MDP 的扫描偏移后自动复位
    #[cfg(feature = "bands")]
    {
        bands_probe();
    }

    // 刻度尺探针（feature = "ruler"）：自带刻度的取存区，一次上机定死偏移与 stride
    #[cfg(feature = "ruler")]
    {
        ruler_probe();
    }

    // MDP 寄存器探针（feature = "mdpinfo"）：直接读硬件寄存器拿到当前帧缓冲地址
    #[cfg(feature = "mdpinfo")]
    {
        mdp_info_probe();
    }

    // 画布探针（feature = "canvas"）：在认定的可见帧上画角标与文字后自动复位
    #[cfg(feature = "canvas")]
    {
        canvas_probe();
    }
    // 探针只验证两件事：入口执行（屏幕变色）+ PSCI 复位（设备自动重启）。
    // 刻意不解析设备树、不起串口——真机（msm8937）没有 /psci 节点，约定用 smc。
    // 少一个环节就少一个挂死点：上一版在 FDT 解析之后才复位，屏幕变了却没重启，
    // 说明卡在复位之前的某一步。
    #[cfg(feature = "probe")]
    {
        splash_probe();
        arch::psci::set_conduit(None);
        arch::psci::reset_after_ms(1000);
    }

    // 阶段色块（红）：kmain 入口。屏幕停在红色 = 卡在设备树解析。
    #[cfg(not(feature = "probe"))]
    fb::paint(SPLASH_BASE, 0x00ff_0000);

    // 0. 黑匣子先就位：手机上唯一能事后取证的通道是 DRAM 里的日志。
    //    日志区取设备树里 splash 保留区的尾部，必须在任何危险动作之前确定。
    #[cfg(not(feature = "probe"))]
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

    // 阶段色块（黄）：设备树解析完成。屏幕停在黄色 = 卡在之后的常规启动。
    #[cfg(not(feature = "probe"))]
    fb::paint(SPLASH_BASE, 0x00ff_ff00);

    // 最小探针（feature = "probe"）：上面已经写屏并请求复位，走不到这里
    #[cfg(not(feature = "probe"))]
    regular_main()
}

fn regular_main() -> ! {
    // 阶段色块（绿）：进入常规启动。屏幕停在绿色 = 卡在 mmu::init()。
    fb::paint(SPLASH_BASE, 0x0000_ff00);

    // 1. MMU：恒等映射设备区与内存区。这一步之前没有任何输出手段
    mmu::init();

    // 阶段色块（青）：MMU 打开后还能刷屏，说明恒等映射覆盖了这块内存。
    // 屏幕停在青色 = 卡在 mmu 之后的设备树再解析或串口初始化。
    fb::paint(SPLASH_BASE, 0x0000_ffff);
    // 青色停一下：它是「MMU 已开」的锚点，后面几步都在它之后再细分
    timer::busy_wait_ms(STAGE_HOLD_MS);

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

    // 阶段色块（品红）：设备树再解析完成、splash 已取出。
    // 屏幕停在品红 = 卡在 console::init 或 bringup。
    fb::paint(SPLASH_BASE, 0x00ff_00ff);
    timer::busy_wait_ms(STAGE_HOLD_MS);

    // 阶段色块（白）：输出通道即将建立，下一步 bringup 会先刷红再刷绿，
    // 最后落到黑底白字的文本终端。
    fb::paint(SPLASH_BASE, 0x00ff_ffff);
    timer::busy_wait_ms(STAGE_HOLD_MS);

    // 3. 输出通道：串口（QEMU 用 PL011；真机用 feature "uart-dm" 走 UART DM）+ 屏幕终端
    if has_pl011 {
        serial::init_pl011();
    }
    console::init(has_pl011 || cfg!(feature = "uart-dm"));
    match splash {
        Some((base, size)) => fb::bringup(base, size),
        // 取不到 splash 就永远不可能有屏幕终端：用深灰标出来，别和别的阶段混淆
        None => {
            fb::paint(SPLASH_BASE, 0x0040_4000);
            timer::busy_wait_ms(1500);
            log::warn!("fb: no splash region; 屏幕需要自己初始化 MDSS");
        }
    }

    // 阶段色块（橙）：若屏幕终端可用，此刻本该是黑底白字；橙色说明日志已写过。
    fb::paint(SPLASH_BASE, 0x00ff_8000);
    timer::busy_wait_ms(STAGE_HOLD_MS);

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

    // 阶段色块（紫红）：全部自检通过——这是「全通」标记色。
    // 随后做一次闪烁校验：白/紫红交替 5 次，标称 1 秒一个周期。
    // 若 CNTFRQ 被读错导致所有 busy_wait 都缩短，这里会变成一片模糊；
    // 那条假设同时解释「300 ms 的红/绿闪过看不见」和「安全网提前复位」。
    for _ in 0..5 {
        fb::paint(SPLASH_BASE, 0x00ff_ffff);
        timer::busy_wait_ms(500);
        fb::paint(SPLASH_BASE, 0x00ff_0080);
        timer::busy_wait_ms(500);
    }

    // 8. 自保：真机一旦停在内核里，设备看起来就跟变砖一样（黑屏、只能长按电源）。
    //    这里主动 PSCI 复位，让设备自己重启回 Android。屏幕正常时这段时间足够
    //    把日志看完；等屏幕路径确认可用后，把 SAFETY_RESET_SECS 调大或去掉。
    log::info!("kernel alive; safety net armed");
    arch::psci::reset_after_ms(SAFETY_RESET_SECS * 1000)
}

/// 探针专用：把 splash 保留区整段刷成红色。
///
/// 地址来自 live DTB 实测值（`splash_region` 的 `reg = 0x90000000 + 20 MiB`），
/// 这块区域 LK 已经配置好并正在持续扫描输出，所以不需要碰 MDSS/DSI 也能看到变化。
/// 刻意不解析设备树、不启 MMU：探针要回答的问题只有一个——
/// 「入口到底执行了没有」。屏幕变色 = 执行了；完全不变 = 镜像没被正确装载。
///
/// 写 `0x00FF0000` 而不是纯红常量：若面板是 RGB888 而非 ARGB8888，
/// 会出现明显的彩色条纹，同样能判定为阳性。
#[cfg(feature = "probe")]
fn splash_probe() {
    const SPLASH_BASE: usize = 0x9000_0000;
    const SPLASH_BYTES: usize = 20 * 1024 * 1024;

    // SAFETY: 这是设备树里声明的保留区，裸机环境下只有我们在写它
    unsafe {
        let pixels = SPLASH_BASE as *mut u32;
        for index in 0..SPLASH_BYTES / 4 {
            core::ptr::write_volatile(pixels.add(index), 0x00FF_0000);
        }
    }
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
