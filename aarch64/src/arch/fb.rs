//! 线性帧缓冲：直接写 LK 连续 splash 的取存区，把屏幕点亮。
//!
//! 这里**不**初始化 DSI 与 MDP：LK 已经把面板点亮，并让 MDP 持续从这块
//! buffer 扫描输出。我们只负责往里写像素——这是最短的「屏幕点亮」路径，
//! 真正的 DSI 驱动等这一条路验证完再补。
//!
//! 两个硬件细节：
//! 1. framebuffer 在 MMU 里是**普通可缓存内存**，而 MDP 是 DMA master，
//!    写完必须对 cache 做 clean（DC CVAC），否则屏幕上看到的还是旧数据；
//! 2. 像素格式与 stride 由 LK 决定，引导阶段先用常量试，看屏幕反馈再定。
use core::arch::asm;

/// 面板几何（ugglite：`qcom,mdss_dsi_sc_ili9881c_720p_video`，720x1280）。
pub const WIDTH: usize = 720;
pub const HEIGHT: usize = 1280;

/// 每像素字节数：4 = ARGB8888（MDP fbdev 常见），3 = RGB888（LK 早期 splash 常见）。
///
/// 真机实测（2026-12-30）：探针按 4 字节写入 `0x00FF0000`，屏幕却出现
/// 3 字节周期的蓝/黑/红条纹——说明这块面板是 **RGB888**，因此真机构建
/// 打开 `fb-rgb888` 特性；默认的 4 留给 QEMU 与其它平台。
#[cfg(feature = "fb-rgb888")]
pub const BYTES_PER_PIXEL: usize = 3;
#[cfg(not(feature = "fb-rgb888"))]
pub const BYTES_PER_PIXEL: usize = 4;

fn format_name(bpp: usize) -> &'static str {
    match bpp {
        4 => "argb8888",
        3 => "rgb888",
        _ => "unknown",
    }
}

pub struct Framebuffer {
    base: usize,
    width: usize,
    height: usize,
    stride: usize,
    bpp: usize,
}

impl Framebuffer {
    /// 用一段物理区间构造帧缓冲；区间放不下整帧时返回 None。
    pub fn new(base: u64, size: u64, width: usize, height: usize, bpp: usize) -> Option<Self> {
        let stride = width * bpp;
        if size < (stride * height) as u64 || base == 0 {
            return None;
        }
        Some(Framebuffer {
            base: base as usize,
            width,
            height,
            stride,
            bpp,
        })
    }

    /// 用一段物理区间构造帧缓冲，**stride 由调用方给出**（真机实测 2096，非 2160）。
    pub fn with_stride(base: u64, size: u64, width: usize, height: usize, bpp: usize, stride: usize) -> Option<Self> {
        if base == 0 || size < (stride * height) as u64 {
            return None;
        }
        Some(Framebuffer {
            base: base as usize,
            width,
            height,
            stride,
            bpp,
        })
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    fn put_pixel(&mut self, x: usize, y: usize, color: u32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let offset = self.base + y * self.stride + x * self.bpp;
        // SAFETY: 构造时已确认整帧落在 splash 取存区内，MMU 把 0x8000_0000 起的
        // 1 GiB 映射为普通内存；用 volatile 防止编译器把逐像素写合并掉
        unsafe {
            if self.bpp == 4 {
                // 小端 ARGB8888：内存里依次是 B,G,R,A
                core::ptr::write_volatile(offset as *mut u32, color);
            } else {
                // RGB888：内存里依次是 B,G,R
                core::ptr::write_volatile(offset as *mut u8, (color & 0xff) as u8);
                core::ptr::write_volatile((offset + 1) as *mut u8, ((color >> 8) & 0xff) as u8);
                core::ptr::write_volatile((offset + 2) as *mut u8, ((color >> 16) & 0xff) as u8);
            }
        }
    }

    /// 整屏填充。
    pub fn fill(&mut self, color: u32) {
        for y in 0..self.height {
            for x in 0..self.width {
                self.put_pixel(x, y, color);
            }
        }
    }

    /// 实心矩形（角标、色块用）。
    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        for dy in 0..h {
            for dx in 0..w {
                self.put_pixel(x + dx, y + dy, color);
            }
        }
    }

    /// 在 (x, y) 画一串 8x8 点阵字符，`scale` 为放大倍数。
    pub fn draw_str(&mut self, x: usize, y: usize, text: &str, scale: usize, fg: u32, bg: u32) {
        let mut cursor = x;
        for ch in text.chars() {
            self.draw_char(cursor, y, ch, scale, fg, bg);
            cursor += 8 * scale;
        }
    }

    fn draw_char(&mut self, x: usize, y: usize, ch: char, scale: usize, fg: u32, bg: u32) {
        use font8x8::{BASIC_FONTS, UnicodeFonts};
        let Some(glyph) = BASIC_FONTS.get(ch) else {
            return;
        };
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..8 {
                let color = if bits & (1 << col) != 0 { fg } else { bg };
                for dy in 0..scale {
                    for dx in 0..scale {
                        self.put_pixel(x + col * scale + dx, y + row * scale + dy, color);
                    }
                }
            }
        }
    }

    /// 把整帧 clean 到内存，让 MDP 能读到刚写的像素。
    pub fn flush(&self) {
        let start = self.base;
        let end = start + self.stride * self.height;
        // SAFETY: DC CVAC 只做 cache clean，不改变内存内容；地址落在已映射区间
        unsafe {
            let mut addr = start & !63;
            while addr < end {
                asm!("dc cvac, {}", in(reg) addr);
                addr += 64;
            }
            asm!("dsb sy");
        }
    }
}

/// 在取存区内按字节区间刷色：用于「窗口」探针——把认定的那一帧单独染黑，
/// 周围留白，屏幕上的白边就直接指出偏移猜得偏大还是偏小。
pub fn paint_range(base: u64, offset: usize, length: usize, color: u32) {
    if base == 0 {
        return;
    }
    let b0 = (color & 0xff) as u8;
    let b1 = ((color >> 8) & 0xff) as u8;
    let b2 = ((color >> 16) & 0xff) as u8;
    // SAFETY: 调用方给出的区间落在 splash 保留区内
    unsafe {
        let bytes = base as *mut u8;
        let mut index = offset;
        while index < offset + length {
            core::ptr::write_volatile(bytes.add(index), b0);
            if index + 1 < offset + length {
                core::ptr::write_volatile(bytes.add(index + 1), b1);
            }
            if index + 2 < offset + length {
                core::ptr::write_volatile(bytes.add(index + 2), b2);
            }
            index += 3;
        }
    }
}

/// 分区刷色：把整块取存区按等宽带子染色，用来反推「MDP 真正在扫哪一段」。
///
/// 真机实测（2026-12-30）：整块 20 MiB 刷纯色一定可见，但只刷开头 2.76 MiB
/// （正好一帧）却完全不可见——说明扫描源在取存区内部有偏移，帧缓冲基址不是
/// 取存区基址。屏幕上出现哪几种颜色、分界在哪，就能算出真实偏移。
pub fn paint_bands(base: u64, colors: &[u32]) {
    const BYTES: usize = 20 * 1024 * 1024;

    if base == 0 || colors.is_empty() {
        return;
    }
    // 带子按像素（3 字节）对齐，剩下的尾巴留黑
    let band = (BYTES / colors.len()) / 3 * 3;
    // SAFETY: 调用方传入的是设备树声明的 splash 保留区
    unsafe {
        let bytes = base as *mut u8;
        for index in 0..BYTES {
            core::ptr::write_volatile(bytes.add(index), 0);
        }
        for (slot, color) in colors.iter().enumerate() {
            let b0 = (color & 0xff) as u8;
            let b1 = ((color >> 8) & 0xff) as u8;
            let b2 = ((color >> 16) & 0xff) as u8;
            let start = slot * band;
            let mut index = start;
            while index + 3 <= start + band {
                core::ptr::write_volatile(bytes.add(index), b0);
                core::ptr::write_volatile(bytes.add(index + 1), b1);
                core::ptr::write_volatile(bytes.add(index + 2), b2);
                index += 3;
            }
        }
    }
}

/// 阶段指示：把整块 splash 区刷成纯色。
///
/// 纯色与 stride 无关，所以即使还不知道面板的行对齐，也能可靠地"看到"
/// 内核走到了哪一步——屏幕停在哪种颜色，就说明卡在那一步之后。
/// 真机上这是没有工作串口时唯一的进度条。
pub fn paint(base: u64, color: u32) {
    const BYTES: usize = 20 * 1024 * 1024; /* splash 保留区实测大小 */

    if base == 0 {
        return;
    }
    // SAFETY: 调用方传入的是设备树里声明的 splash 保留区
    unsafe {
        if BYTES_PER_PIXEL == 4 {
            let pixels = base as *mut u32;
            for index in 0..BYTES / 4 {
                core::ptr::write_volatile(pixels.add(index), color);
            }
        } else {
            let bytes = base as *mut u8;
            let b0 = (color & 0xff) as u8;
            let b1 = ((color >> 8) & 0xff) as u8;
            let b2 = ((color >> 16) & 0xff) as u8;
            let mut index = 0;
            while index + 3 <= BYTES {
                core::ptr::write_volatile(bytes.add(index), b0);
                core::ptr::write_volatile(bytes.add(index + 1), b1);
                core::ptr::write_volatile(bytes.add(index + 2), b2);
                index += 3;
            }
        }
    }
}

/// 引导阶段的帧缓冲初始化：颜色过渡 + 进入文本模式，确认 MDP 真的在扫这块内存。
pub fn bringup(base: u64, size: u64) {
    let Some(fb) = Framebuffer::new(base, size, WIDTH, HEIGHT, BYTES_PER_PIXEL) else {
        log::warn!(
            "fb: splash region {base:#x} + {} KiB 放不下 {WIDTH}x{HEIGHT} {}",
            size / 1024,
            format_name(BYTES_PER_PIXEL)
        );
        return;
    };

    // 先红后绿：屏幕上必然能看到变化，说明这块内存就是当前扫描源。
    // 用 paint（整块 20 MiB）而不是 Framebuffer::fill：MDP 可能双缓冲扫描，
    // 只覆盖前 2.7 MiB 的 fill 有概率落在当前没被扫描的那一半上。
    paint(base, 0x00ff_0000);
    crate::arch::timer::busy_wait_ms(400);
    paint(base, 0x0000_ff00);
    crate::arch::timer::busy_wait_ms(400);

    let stride = fb.stride();
    let console = TextConsole {
        fb,
        col: 0,
        row: 0,
        scale: CONSOLE_SCALE,
    };
    // SAFETY: 单核、开中断之前，只有日志路径会访问这个静态
    unsafe { *core::ptr::addr_of_mut!(CONSOLE) = Some(console) };
    console_clear();
    log::info!(
        "fb: text console {}x{} @ {base:#x} stride {} {}",
        WIDTH,
        HEIGHT,
        stride,
        format_name(BYTES_PER_PIXEL)
    );
}

/// 帧缓冲上的字符终端：手机上没有可读的串口，屏幕就是内核的控制台。
pub const CONSOLE_SCALE: usize = 2;

struct TextConsole {
    fb: Framebuffer,
    col: usize,
    row: usize,
    scale: usize,
}

impl TextConsole {
    fn glyph_size(&self) -> usize {
        8 * self.scale
    }

    fn columns(&self) -> usize {
        WIDTH / self.glyph_size()
    }

    fn rows(&self) -> usize {
        HEIGHT / self.glyph_size()
    }

    fn clear(&mut self) {
        self.fb.fill(0x0000_0000);
        self.col = 0;
        self.row = 0;
        self.fb.flush();
    }

    fn write(&mut self, text: &str) {
        let scale = self.scale;
        for ch in text.chars() {
            match ch {
                '\n' => {
                    self.col = 0;
                    self.row += 1;
                }
                '\r' => self.col = 0,
                ch => {
                    if self.col >= self.columns() {
                        self.col = 0;
                        self.row += 1;
                    }
                    if self.row >= self.rows() {
                        // 引导阶段的日志一屏足够；写满就清屏重来
                        self.fb.fill(0x0000_0000);
                        self.row = 0;
                    }
                    let x = self.col * self.glyph_size();
                    let y = self.row * self.glyph_size();
                    self.fb.draw_char(x, y, ch, scale, 0x00ff_ffff, 0);
                    self.col += 1;
                }
            }
        }
        self.fb.flush();
    }
}

static mut CONSOLE: Option<TextConsole> = None;

/// 文本控制台是否已就绪（没有 splash 区时为 false，日志只走串口）。
pub fn console_ready() -> bool {
    // SAFETY: 单核引导阶段，只读判断
    unsafe { (*core::ptr::addr_of!(CONSOLE)).is_some() }
}

fn console_clear() {
    // SAFETY: 单核引导阶段
    unsafe {
        if let Some(console) = &mut *core::ptr::addr_of_mut!(CONSOLE) {
            console.clear();
        }
    }
}

/// 把一段文本写到屏幕上的终端（未初始化时静默丢弃）。
pub fn console_write(text: &str) {
    // SAFETY: 单核引导阶段；日志与异常处理器都在同一个核上串行进入
    unsafe {
        if let Some(console) = &mut *core::ptr::addr_of_mut!(CONSOLE) {
            console.write(text);
        }
    }
}

/// `core::fmt` 适配：让日志宏直接往屏幕终端上写。
pub fn console_write_fmt(args: core::fmt::Arguments) {
    use core::fmt::Write;
    struct Sink;
    impl Write for Sink {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            console_write(s);
            Ok(())
        }
    }
    let _ = Sink.write_fmt(args);
}

/// 光栅化自检：在静态内存里画一个字，验证像素确实按点阵落下。
///
/// QEMU 上没有 splash 取存区，这是引导阶段唯一能自动验证的部分。
pub fn selftest() -> bool {
    #[repr(C, align(64))]
    struct Buf([u8; 32 * 32 * 4]);
    static mut BUF: Buf = Buf([0; 32 * 32 * 4]);

    let addr = &raw mut BUF as u64;
    let Some(mut fb) = Framebuffer::new(addr, 32 * 32 * 4, 32, 32, 4) else {
        return false;
    };
    fb.fill(0);
    fb.draw_str(0, 0, "A", 1, 0x00ff_ffff, 0);

    // 借用同一块内存检查结果（自检只在单核、开中断之前跑）
    let pixels = unsafe { &*core::ptr::addr_of!(BUF).cast::<[u32; 32 * 32]>() };
    let glyph = pixels[..8 * 32]
        .iter()
        .filter(|&&p| p == 0x00ff_ffff)
        .count();
    let outside = pixels[8 * 32..].iter().filter(|&&p| p != 0).count();
    // 'A' 的 8x8 点阵大约 20~40 个亮点；再往下必须一个像素都没碰
    (10..=48).contains(&glyph) && outside == 0
}
