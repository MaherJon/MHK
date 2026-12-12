//! 线性帧缓冲终端：VBE(dispi) 设模式 + LFB 映射 + 8x8 点阵字体渲染。
//!
//! bootloader 0.9 只提供 VGA 文本模式，因此这里直接和「Bochs/QEMU 标准 VGA」
//! 的 VBE 扩展寄存器（0x1CE/0x1CF）对话：先关掉当前模式，写入目标分辨率与
//! 32bpp，再置 LFB 使能。帧缓冲物理地址从 PCI 配置空间的 BAR0 读出，然后
//! 用页表映射到内核高半区的一个固定虚拟地址。
//!
//! 检测失败（真实硬件的 VBE 需要 BIOS 实模式调用）时返回 `None`，控制台
//! 回退到 VGA 文本模式；串口输出始终不受影响。
use core::fmt;

use font8x8::{BASIC_FONTS, UnicodeFonts};
use x86_64::structures::paging::{Page, PageSize, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

use crate::memory::paging;

/// 帧缓冲映射到的内核虚拟地址（高半区 L4 索引 288，bootloader 不使用）。
const LFB_BASE: u64 = 0x_FFFF_9000_0000_0000;

/// 目标显示模式：1280x800，32bpp（QEMU 标准 VGA 的 dispi 支持任意分辨率）。
const TARGET_WIDTH: u16 = 1280;
const TARGET_HEIGHT: u16 = 800;

/// 字体放大倍数：8x8 点阵放大 2 倍 -> 16x16 像素/字符。
const SCALE: usize = 2;
const GLYPH_W: usize = 8;
const GLYPH_H: usize = 8;
const CELL_W: usize = GLYPH_W * SCALE;
const CELL_H: usize = GLYPH_H * SCALE;

/// 默认前景/背景色（0x00RRGGBB）。
pub const COLOR_TEXT: u32 = 0x00D8D8D8;
pub const COLOR_BG: u32 = 0x0010_1418;

// ---------------------------------------------------------------------------
// VBE(dispi) 模式设置
// ---------------------------------------------------------------------------

mod vbe {
    use x86_64::instructions::port::Port;

    const INDEX_PORT: u16 = 0x1CE;
    const DATA_PORT: u16 = 0x1CF;

    const INDEX_ID: u16 = 0;
    const INDEX_XRES: u16 = 1;
    const INDEX_YRES: u16 = 2;
    const INDEX_BPP: u16 = 3;
    const INDEX_ENABLE: u16 = 4;

    const DISABLED: u16 = 0x0000;
    const ENABLED: u16 = 0x0001;
    const LFB_ENABLED: u16 = 0x0040;

    fn write(index: u16, value: u16) {
        // SAFETY: 0x1CE/0x1CF 是 VGA 设备上的 VBE 扩展寄存器端口
        unsafe {
            Port::new(INDEX_PORT).write(index);
            Port::new(DATA_PORT).write(value);
        }
    }

    fn read(index: u16) -> u16 {
        // SAFETY: 同上
        unsafe {
            Port::new(INDEX_PORT).write(index);
            Port::new(DATA_PORT).read()
        }
    }

    /// 读取 dispi 版本号；0xFFFF 或越界说明设备没有该扩展。
    pub fn version() -> Option<u16> {
        let id = read(INDEX_ID);
        (0xB0C0..=0xB0C5).contains(&id).then_some(id)
    }

    /// 切换到 `width x height @ 32bpp` 线性帧缓冲模式；返回是否成功。
    pub fn set_mode(width: u16, height: u16) -> bool {
        if version().is_none() {
            return false;
        }
        write(INDEX_ENABLE, DISABLED);
        write(INDEX_XRES, width);
        write(INDEX_YRES, height);
        write(INDEX_BPP, 32);
        write(INDEX_ENABLE, ENABLED | LFB_ENABLED);
        // 回读确认：不支持的分辨率会被硬件忽略或裁剪
        read(INDEX_XRES) == width && read(INDEX_YRES) == height && read(INDEX_BPP) == 32
    }
}

// ---------------------------------------------------------------------------
// PCI：定位 VGA 设备并读出帧缓冲基址（BAR0）
// ---------------------------------------------------------------------------

mod pci {
    use x86_64::instructions::port::Port;

    const CONFIG_ADDRESS: u16 = 0xCF8;
    const CONFIG_DATA: u16 = 0xCFC;

    /// 标准 VGA 兼容设备（QEMU/Bochs std-VGA）。
    const VGA_VENDOR: u32 = 0x1234;
    const VGA_DEVICE: u32 = 0x1111;

    fn read_config(slot: u8, offset: u8) -> u32 {
        let address = 0x8000_0000 | ((slot as u32) << 11) | ((offset as u32) & 0xFC);
        // SAFETY: 0xCF8/0xCFC 是 PCI 配置空间访问端口
        unsafe {
            Port::new(CONFIG_ADDRESS).write(address);
            Port::new(CONFIG_DATA).read()
        }
    }

    fn write_config(slot: u8, offset: u8, value: u32) {
        let address = 0x8000_0000 | ((slot as u32) << 11) | ((offset as u32) & 0xFC);
        // SAFETY: 同上
        unsafe {
            Port::new(CONFIG_ADDRESS).write(address);
            Port::new(CONFIG_DATA).write(value);
        }
    }

    /// 帧缓冲物理基址（BAR0）；找不到 VGA 设备或 BAR 无效时返回 None。
    pub fn framebuffer_bar() -> Option<u64> {
        for slot in 0..32u8 {
            let id = read_config(slot, 0);
            if id == u32::MAX {
                continue;
            }
            let vendor = id & 0xFFFF;
            let device = id >> 16;
            if vendor != VGA_VENDOR || device != VGA_DEVICE {
                continue;
            }
            let bar = read_config(slot, 0x10);
            // bit0 = 1 表示 I/O 空间 BAR，不能当帧缓冲用
            if bar & 1 != 0 || bar & !0xF == 0 {
                return None;
            }
            // 打开 MEMORY_SPACE（bit1），否则 LFB 访问会落到空处
            let command = read_config(slot, 0x04);
            write_config(slot, 0x04, command | 0b10);
            return Some((bar & !0xF) as u64);
        }
        None
    }
}

// ---------------------------------------------------------------------------
// 帧缓冲终端
// ---------------------------------------------------------------------------

/// 线性帧缓冲上的字符终端。
///
/// 字符网格尺寸由分辨率与字体放大倍数决定（1280x800 -> 80x50）。
/// 所有绘制都是直接写像素：滚动是整行像素搬移，文字是 8x8 点阵逐位填充。
pub struct FbConsole {
    /// 帧缓冲像素（`stride * height` 个 32bpp 像素）。
    pixels: &'static mut [u32],
    stride: usize,
    width: usize,
    height: usize,
    cols: usize,
    rows: usize,
    col: usize,
    row: usize,
    fg: u32,
    bg: u32,
}

impl FbConsole {
    fn new(pixels: &'static mut [u32], width: usize, height: usize) -> Self {
        let cols = width / CELL_W;
        let rows = height / CELL_H;
        let mut console = FbConsole {
            pixels,
            stride: width,
            width,
            height,
            cols,
            rows,
            col: 0,
            row: 0,
            fg: COLOR_TEXT,
            bg: COLOR_BG,
        };
        console.clear();
        console
    }

    /// 字符网格尺寸（列, 行）。
    pub fn dimensions(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    /// 设置当前前景色（每行日志按级别换色）。
    pub fn set_fg(&mut self, fg: u32) {
        self.fg = fg;
    }

    /// 清屏并把光标移回左上角。
    pub fn clear(&mut self) {
        self.pixels.fill(self.bg);
        self.col = 0;
        self.row = 0;
    }

    /// 按字节写屏；非 UTF-8 字节按原样当作 Latin-1 字符显示。
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
    }

    fn write_byte(&mut self, byte: u8) {
        match byte {
            b'\n' => self.new_line(),
            b'\r' => self.col = 0,
            b'\x08' => self.backspace(),
            // 换页符：清屏（shell 的 `clear` 命令复用这个约定）
            b'\x0c' => self.clear(),
            b'\t' => {
                for _ in 0..4 {
                    self.write_byte(b' ');
                }
            }
            byte => {
                if self.col >= self.cols {
                    self.new_line();
                }
                self.draw_char(self.col, self.row, byte);
                self.col += 1;
            }
        }
    }

    fn backspace(&mut self) {
        if self.col == 0 {
            return;
        }
        self.col -= 1;
        self.draw_char(self.col, self.row, b' ');
    }

    fn new_line(&mut self) {
        self.col = 0;
        self.row += 1;
        if self.row >= self.rows {
            self.scroll();
            self.row = self.rows - 1;
        }
    }

    /// 整屏上移一个字符行，并清空最后一行。
    fn scroll(&mut self) {
        let shift = CELL_H * self.stride;
        let end = self.height * self.stride;
        self.pixels.copy_within(shift..end, 0);
        let last = self.height - CELL_H;
        for y in last..self.height {
            let start = y * self.stride;
            self.pixels[start..start + self.width].fill(self.bg);
        }
    }

    fn draw_char(&mut self, col: usize, row: usize, byte: u8) {
        // 点阵字体：每字节一行，bit0 为最左列
        let glyph = BASIC_FONTS.get(byte as char).unwrap_or([0u8; GLYPH_H]);
        let x0 = col * CELL_W;
        let y0 = row * CELL_H;
        for (gy, bits) in glyph.iter().enumerate() {
            for gx in 0..GLYPH_W {
                let color = if bits & (1 << gx) != 0 {
                    self.fg
                } else {
                    self.bg
                };
                for sy in 0..SCALE {
                    for sx in 0..SCALE {
                        self.put(x0 + gx * SCALE + sx, y0 + gy * SCALE + sy, color);
                    }
                }
            }
        }
    }

    fn put(&mut self, x: usize, y: usize, color: u32) {
        if x < self.width && y < self.height {
            self.pixels[y * self.stride + x] = color;
        }
    }
}

impl fmt::Write for FbConsole {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_bytes(s.as_bytes());
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 初始化
// ---------------------------------------------------------------------------

/// 尝试启用线性帧缓冲终端；失败返回 None（调用方回退 VGA 文本）。
pub fn init() -> Option<FbConsole> {
    vbe::version()?;
    let bar = pci::framebuffer_bar()?;
    if !vbe::set_mode(TARGET_WIDTH, TARGET_HEIGHT) {
        log::warn!("[fb] VBE mode set to {TARGET_WIDTH}x{TARGET_HEIGHT} rejected");
        return None;
    }

    let stride = TARGET_WIDTH as usize;
    let size = stride * TARGET_HEIGHT as usize * 4;
    if !map_lfb(bar, size) {
        log::warn!("[fb] cannot map {size} bytes of LFB at phys {bar:#x}");
        return None;
    }
    // SAFETY: [LFB_BASE, LFB_BASE + size) 刚由 map_lfb 建立映射，
    // 指向 VGA 设备的线性帧缓冲；本模块是它的唯一所有者
    let pixels = unsafe { core::slice::from_raw_parts_mut(LFB_BASE as *mut u32, size / 4) };
    log::info!(
        "[fb] VBE mode {TARGET_WIDTH}x{TARGET_HEIGHT}x32, LFB phys {bar:#x} mapped at {LFB_BASE:#x}"
    );
    Some(FbConsole::new(
        pixels,
        TARGET_WIDTH as usize,
        TARGET_HEIGHT as usize,
    ))
}

/// 把帧缓冲物理区间映射到 [`LFB_BASE`]（MMIO：不缓存）。
fn map_lfb(base: u64, size: usize) -> bool {
    let pages = size.div_ceil(Size4KiB::SIZE as usize);
    for i in 0..pages {
        let phys = PhysAddr::new(base + (i * Size4KiB::SIZE as usize) as u64);
        let virt = VirtAddr::new(LFB_BASE + (i * Size4KiB::SIZE as usize) as u64);
        let frame = PhysFrame::<Size4KiB>::containing_address(phys);
        let page = Page::<Size4KiB>::containing_address(virt);
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_CACHE;
        if paging::map_in_l4(paging::boot_l4(), page, frame, flags).is_err() {
            return false;
        }
    }
    true
}
