//! mkbootimg：把 arm64 Linux Image 打成 Android boot image。
//!
//! 为什么不照搬 AOSP 的 python 版：这台机器上没有 python3，而 boot image
//! 头本身只是定长小端字段，Rust 写起来更短、还能顺手加上 `--template`
//! （从原厂 boot.img 继承 page_size、各段地址与 cmdline）和 `--info`。
//!
//! 用法：
//!   mkbootimg --kernel Image --template stock-boot.img --output boot.img
//!   mkbootimg --info stock-boot.img
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// v0/v1/v2 头中固定部分的长度（到 extra_cmdline 结束）。
const HEADER_BASE: usize = 1632;
const MAGIC: &[u8; 8] = b"ANDROID!";

#[derive(Debug)]
struct BootImage {
    page_size: usize,
    header_version: u32,
    kernel_addr: u32,
    ramdisk_addr: u32,
    tags_addr: u32,
    dtb_addr: u32,
    cmdline: String,
    name: String,
    kernel: Vec<u8>,
    ramdisk: Vec<u8>,
    dtb: Vec<u8>,
}

impl BootImage {
    fn parse(img: &[u8]) -> Result<Self, String> {
        if img.len() < HEADER_BASE {
            return Err(format!("文件只有 {} 字节，不足 boot image 头", img.len()));
        }
        if &img[..8] != MAGIC {
            return Err("magic 不是 ANDROID!".into());
        }
        let u32_at = |off: usize| u32::from_le_bytes(img[off..off + 4].try_into().unwrap());
        let u64_at = |off: usize| u64::from_le_bytes(img[off..off + 8].try_into().unwrap());

        let page_size = u32_at(36) as usize;
        if !matches!(page_size, 2048 | 4096 | 8192 | 16384) {
            return Err(format!("page_size {page_size} 不合法"));
        }
        let header_version = u32_at(40);
        let kernel_size = u32_at(8) as usize;
        let ramdisk_size = u32_at(16) as usize;
        let second_size = u32_at(24) as usize;

        let align = |n: usize| n.div_ceil(page_size) * page_size;
        let kernel_off = page_size;
        let ramdisk_off = kernel_off + align(kernel_size);
        let second_off = ramdisk_off + align(ramdisk_size);
        let dtb_off = second_off + align(second_size);
        let dtb_size = if header_version >= 2 {
            u32_at(1648) as usize
        } else {
            // v0/v1 的头里没有 dtb_size：段尾要么是 QCDT 表（高通 LK 要的格式，
            // 长度写在表头 total_size），要么是裸 FDT（自己报 totalsize）；
            // 两者都不是就说明这个 boot.img 不带设备树（DTB 在别的分区）
            img.get(dtb_off..)
                .map(|rest| {
                    if rest.len() >= 8 && rest.starts_with(b"QCDT") {
                        u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize
                    } else {
                        fdt_len(rest).unwrap_or(0)
                    }
                })
                .unwrap_or(0)
        };

        let slice = |off: usize, len: usize| -> Vec<u8> {
            if off + len > img.len() {
                Vec::new()
            } else {
                img[off..off + len].to_vec()
            }
        };

        Ok(BootImage {
            page_size,
            header_version,
            kernel_addr: u32_at(12),
            ramdisk_addr: u32_at(20),
            tags_addr: u32_at(32),
            dtb_addr: if header_version >= 2 { u32_at(1660) } else { 0 },
            cmdline: cstr(&img[64..576]),
            name: cstr(&img[48..64]),
            kernel: slice(kernel_off, kernel_size),
            ramdisk: slice(ramdisk_off, ramdisk_size),
            dtb: if header_version >= 2 && dtb_size > 0 {
                slice(u64_at(1648) as usize, dtb_size)
            } else if dtb_size > 0 {
                slice(dtb_off, dtb_size)
            } else {
                Vec::new()
            },
        })
    }

    /// 组装成完整镜像（头 + kernel + ramdisk + dtb，全部按 page_size 补齐）。
    fn build(&self) -> Vec<u8> {
        let page = self.page_size;
        let align = |n: usize| n.div_ceil(page) * page;

        let mut header = Vec::with_capacity(page);
        header.extend_from_slice(MAGIC);
        header.extend_from_slice(&(self.kernel.len() as u32).to_le_bytes());
        header.extend_from_slice(&self.kernel_addr.to_le_bytes());
        header.extend_from_slice(&(self.ramdisk.len() as u32).to_le_bytes());
        header.extend_from_slice(&self.ramdisk_addr.to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes()); // second_size
        header.extend_from_slice(&0u32.to_le_bytes()); // second_addr
        header.extend_from_slice(&self.tags_addr.to_le_bytes());
        header.extend_from_slice(&(page as u32).to_le_bytes());
        header.extend_from_slice(&self.header_version.to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes()); // os_version
        let mut name = [0u8; 16];
        copy_str(&mut name, &self.name);
        header.extend_from_slice(&name);
        let mut cmdline = [0u8; 512];
        copy_str(&mut cmdline, &self.cmdline);
        header.extend_from_slice(&cmdline);
        header.extend_from_slice(&[0u8; 32]); // id（v1 起弃用，LK 不校验）
        header.extend_from_slice(&[0u8; 1024]); // extra_cmdline

        // v1/v2 附加字段：必须与 AOSP 结构体逐字节一致（packed，u32 后紧跟 u64）。
        // 之前写成 8/8/8 字节，导致 dtb_size 落在错的偏移——LK 按 v2 布局读
        // 0x668（1648）处的 dtb_size，读到 0 就报 "dtb not found"。
        if self.header_version >= 1 {
            header.extend_from_slice(&0u32.to_le_bytes()); // recovery_dtbo_size @1632
            header.extend_from_slice(&0u64.to_le_bytes()); // recovery_dtbo_offset @1636
            let header_size: u32 = if self.header_version >= 2 { 1660 } else { 1648 };
            header.extend_from_slice(&header_size.to_le_bytes()); // @1644
        }
        if self.header_version >= 2 {
            header.extend_from_slice(&(self.dtb.len() as u32).to_le_bytes()); // dtb_size @1648
            header.extend_from_slice(&self.dtb_addr.to_le_bytes()); // dtb_addr @1652
        }

        let mut out =
            Vec::with_capacity(page * 3 + align(self.kernel.len()) + align(self.dtb.len()));
        out.extend_from_slice(&header);
        out.resize(align(header.len()), 0);
        out.extend_from_slice(&self.kernel);
        out.resize(out.len().div_ceil(page) * page, 0);
        if !self.ramdisk.is_empty() {
            out.extend_from_slice(&self.ramdisk);
            out.resize(out.len().div_ceil(page) * page, 0);
        }
        if !self.dtb.is_empty() {
            out.extend_from_slice(&self.dtb);
            out.resize(out.len().div_ceil(page) * page, 0);
        }
        out
    }

    fn describe(&self) -> String {
        format!(
            "page_size={} header_version={} kernel={}B@{:#x} ramdisk={}B@{:#x} \
             dtb={}B@{:#x} tags={:#x}\n           name={:?}\n           cmdline={:?}",
            self.page_size,
            self.header_version,
            self.kernel.len(),
            self.kernel_addr,
            self.ramdisk.len(),
            self.ramdisk_addr,
            self.dtb.len(),
            self.dtb_addr,
            self.tags_addr,
            self.name,
            self.cmdline
        )
    }
}

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// 设备树（FDT）自报的总长度：magic 0xd00dfeed 与 totalsize 都是大端。
fn fdt_len(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 8 || u32::from_be_bytes(bytes[..4].try_into().ok()?) != 0xd00d_feed {
        return None;
    }
    let total = u32::from_be_bytes(bytes[4..8].try_into().ok()?) as usize;
    (total > 0 && total <= bytes.len()).then_some(total)
}

fn be32(data: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn align_to(value: usize, align: usize) -> usize {
    value.div_ceil(align) * align
}

/// 读 FDT 根节点的某个 u32 数组属性（如 `qcom,msm-id`）。
///
/// 只走一遍结构块：根节点的属性深度是 1，命中即返回。
fn fdt_root_prop(dtb: &[u8], wanted: &str) -> Option<Vec<u32>> {
    if fdt_len(dtb).is_none() {
        return None;
    }
    let off_struct = be32(dtb, 8) as usize;
    let off_strings = be32(dtb, 12) as usize;
    let struct_end = off_struct + be32(dtb, 36) as usize;
    let mut off = off_struct;
    let mut depth = 0usize;

    while off + 4 <= struct_end && off + 4 <= dtb.len() {
        let token = be32(dtb, off);
        off += 4;
        match token {
            1 => {
                // BEGIN_NODE：跳过 NUL 结尾的节点名（4 字节对齐）
                while off < dtb.len() && dtb[off] != 0 {
                    off += 1;
                }
                off = align_to(off + 1, 4).min(dtb.len());
                depth += 1;
            }
            2 => depth = depth.saturating_sub(1),
            3 => {
                if off + 8 > dtb.len() {
                    return None;
                }
                // PROP：长度、名字偏移、值
                let len = be32(dtb, off) as usize;
                let nameoff = be32(dtb, off + 4) as usize;
                off += 8;
                if off + len > dtb.len() {
                    return None;
                }
                let value = &dtb[off..off + len];
                off = align_to(off + len, 4);
                let name_start = off_strings + nameoff;
                let mut name_end = name_start;
                while name_end < dtb.len() && dtb[name_end] != 0 {
                    name_end += 1;
                }
                let name = core::str::from_utf8(&dtb[name_start..name_end]).ok()?;
                if depth == 1 && name == wanted {
                    let cells = value
                        .chunks_exact(4)
                        .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    return Some(cells);
                }
            }
            4 => {}     // NOP
            9 => break, // END
            _ => break,
        }
    }
    None
}

/// 把裸 DTB 包成高通 LK 认的 QCDT 表（`dt.img`）。
///
/// `fastboot boot` 时 LK 只从 boot image 尾部找 QCDT 表，裸 FDT 会报
/// “dtb not found”。表项按 DTB 自己的 `qcom,msm-id` × `qcom,board-id`
/// 生成（同一份 DTB 复用），这样无论 LK 报告的是哪个 platform id 都能命中。
fn wrap_qcdt(dtb: &[u8], page: usize) -> Option<Vec<u8>> {
    let msm_ids = fdt_root_prop(dtb, "qcom,msm-id")?;
    let board = fdt_root_prop(dtb, "qcom,board-id")?;
    let board_id = *board.first()?;
    let dt_size = fdt_len(dtb)?;

    let mut entries: Vec<(u32, u32)> = Vec::new();
    for pair in msm_ids.chunks(2) {
        // rev 可能是 board-id、子类型或 LK 自己的 target id，把 0..=0x20 全放进去
        // （含 DTB 自报的 board-id），这样只要 platform id 命中，rev 一定能匹配
        let mut revs: Vec<u32> = (0..=0x20).collect();
        if !revs.contains(&board_id) {
            revs.push(board_id);
        }
        for rev in revs {
            let entry = (pair[0], rev);
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
    }
    if entries.is_empty() {
        return None;
    }

    let count = entries.len();
    let dt_offset = 32 + 32 * count;
    let total_size = dt_offset + align_to(dt_size, page);
    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(b"QCDT");
    for value in [
        total_size as u32,
        32, // header_size
        32, // dt_entry_size
        count as u32,
        32,          // dt_entries_offset
        page as u32, // page_size
        0,           // version
    ] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for (id, rev) in &entries {
        out.extend_from_slice(&(dt_size as u32).to_le_bytes());
        out.extend_from_slice(&(dt_offset as u32).to_le_bytes());
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&rev.to_le_bytes());
        out.extend_from_slice(&[0u8; 16]); // custom（v0 不用）
    }
    out.extend_from_slice(&dtb[..dt_size]);
    out.resize(total_size, 0);
    Some(out)
}

fn copy_str(dst: &mut [u8], src: &str) {
    let bytes = src.as_bytes();
    let len = bytes.len().min(dst.len());
    dst[..len].copy_from_slice(&bytes[..len]);
}

/// 空的 newc cpio 归档（只有 TRAILER 记录）。
///
/// 我们的内核不使用 initramfs，但部分 2017 年的 LK 会拒绝 ramdisk_size = 0，
/// 所以塞一个合法的最小归档——gzip 里用 deflate 的 stored 块，不引入压缩依赖。
fn empty_ramdisk() -> Vec<u8> {
    let name = b"TRAILER!!!";
    let mut cpio = Vec::new();
    cpio.extend_from_slice(b"070701");
    for field in [0u32, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, name.len() as u32 + 1, 0] {
        cpio.extend_from_slice(format!("{field:08x}").as_bytes());
    }
    cpio.extend_from_slice(name);
    cpio.push(0);
    while cpio.len() % 512 != 0 {
        cpio.push(0);
    }
    gzip_stored(&cpio)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// 最小 gzip 写入器：只用 deflate 的 stored（不压缩）块，无需任何依赖。
fn gzip_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0x03];
    let mut offset = 0;
    loop {
        let len = (data.len() - offset).min(0xffff);
        let last = offset + len == data.len();
        out.push(if last { 1 } else { 0 });
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&(!(len as u16)).to_le_bytes());
        out.extend_from_slice(&data[offset..offset + len]);
        offset += len;
        if last {
            break;
        }
    }
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

struct Args {
    kernel: Option<PathBuf>,
    ramdisk: Option<PathBuf>,
    dtb: Option<PathBuf>,
    output: Option<PathBuf>,
    template: Option<PathBuf>,
    info: Option<PathBuf>,
    base: u32,
    kernel_offset: u32,
    ramdisk_offset: u32,
    tags_offset: u32,
    dtb_offset: u32,
    page_size: usize,
    cmdline: Option<String>,
    name: Option<String>,
    /// 不生成 ramdisk（ramdisk_size = 0）
    no_ramdisk: bool,
    /// 不要把裸 FDT 包成 QCDT（v2 头的 dtb 段按 AOSP 约定是裸设备树）
    no_qcdt: bool,
    /// 按 Image.gz-dtb 打包：内核段 = gzip(Image) + 裸 FDT（本机原厂镜像的布局）
    append_dtb: bool,
    /// 显式指定头版本（未给时沿用模板）
    header_version: Option<u32>,
}

impl Default for Args {
    fn default() -> Self {
        // 与 AOSP mkbootimg 一致的默认值（32 位 base + 常见偏移）
        Args {
            kernel: None,
            ramdisk: None,
            dtb: None,
            output: None,
            template: None,
            info: None,
            base: 0x8000_0000,
            kernel_offset: 0x0000_8000,
            ramdisk_offset: 0x0100_0000,
            tags_offset: 0x0000_0100,
            dtb_offset: 0x01f0_0000,
            page_size: 2048,
            cmdline: None,
            name: None,
            no_ramdisk: false,
            no_qcdt: false,
            append_dtb: false,
            header_version: None,
        }
    }
}

fn parse_hex(text: &str) -> Result<u32, String> {
    let text = text.trim();
    let (digits, radix) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(rest) => (rest, 16),
        None => (text, 10),
    };
    u32::from_str_radix(digits, radix).map_err(|err| format!("无法解析数值 {text}: {err}"))
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{flag} 缺少参数值"));
        match flag.as_str() {
            "--kernel" => args.kernel = Some(PathBuf::from(value()?)),
            "--ramdisk" => args.ramdisk = Some(PathBuf::from(value()?)),
            "--dtb" => args.dtb = Some(PathBuf::from(value()?)),
            "--output" | "-o" => args.output = Some(PathBuf::from(value()?)),
            "--template" => args.template = Some(PathBuf::from(value()?)),
            "--info" => args.info = Some(PathBuf::from(value()?)),
            "--base" => args.base = parse_hex(&value()?)?,
            "--kernel-offset" => args.kernel_offset = parse_hex(&value()?)?,
            "--ramdisk-offset" => args.ramdisk_offset = parse_hex(&value()?)?,
            "--no-ramdisk" => args.no_ramdisk = true,
            "--no-qcdt" => args.no_qcdt = true,
            "--append-dtb" => args.append_dtb = true,
            "--tags-offset" => args.tags_offset = parse_hex(&value()?)?,
            "--dtb-offset" => args.dtb_offset = parse_hex(&value()?)?,
            "--page-size" => {
                args.page_size = parse_hex(&value()?)?
                    .try_into()
                    .map_err(|_| "page size 过大".to_string())?
            }
            "--header-version" => args.header_version = Some(parse_hex(&value()?)?),
            "--cmdline" => args.cmdline = Some(value()?),
            "--name" => args.name = Some(value()?),
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(args)
}

fn print_help() {
    println!(
        "mkbootimg —— 把 arm64 Linux Image 打成 Android boot image\n\
         \n\
         --kernel <path>         内核（arm64 Image）\n\
         --ramdisk <path>        可选；不给则用内置的最小 gzip+cpio 空归档\n\
         --no-ramdisk            不生成 ramdisk（ramdisk_size = 0，DTB 偏移两种算法重合）\n\
         --dtb <path>            可选；给了 --template 可从原厂镜像里取\n\
         --template <path>       原厂 boot.img：继承 page_size/地址/cmdline/设备树\n\
         --output <path>         输出文件\n\
         --info <path>           只打印已有 boot.img 的头信息\n\
         --base <hex>            默认 0x80000000\n\
         --kernel-offset <hex>   默认 0x00008000\n\
         --ramdisk-offset <hex>  默认 0x01000000\n\
         --tags-offset <hex>     默认 0x00000100\n\
         --dtb-offset <hex>      默认 0x01f00000\n\
         --page-size <n>         默认 2048\n\
         --header-version <n>    默认 0（v0）；需要 dtb_size 字段时用 2\n\
         --cmdline <str>\n\
         --name <str>"
    );
}

fn read(path: &Path, what: &str) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|err| format!("读取{what} {} 失败：{err}", path.display()))
}

fn run(args: Args) -> Result<(), String> {
    if let Some(path) = &args.info {
        let image = BootImage::parse(&read(path, "boot image")?)?;
        println!("{}", path.display());
        println!("  {}", image.describe());
        return Ok(());
    }

    let kernel_path = args.kernel.as_ref().ok_or("缺少 --kernel")?;
    let output = args.output.as_ref().ok_or("缺少 --output")?;

    let mut image = BootImage {
        page_size: args.page_size,
        header_version: args.header_version.unwrap_or(0),
        kernel_addr: args.base.wrapping_add(args.kernel_offset),
        ramdisk_addr: args.base.wrapping_add(args.ramdisk_offset),
        tags_addr: args.base.wrapping_add(args.tags_offset),
        dtb_addr: args.base.wrapping_add(args.dtb_offset),
        cmdline: args
            .cmdline
            .clone()
            .unwrap_or_else(|| "console=ttyMSM0,115200n8".to_string()),
        name: args
            .name
            .clone()
            .unwrap_or_else(|| "MHK aarch64".to_string()),
        kernel: read(kernel_path, "内核")?,
        ramdisk: Vec::new(),
        dtb: Vec::new(),
    };

    // 原厂镜像：page_size、各段地址、cmdline、设备树都以它为准
    if let Some(path) = &args.template {
        let template = BootImage::parse(&read(path, "模板 boot image")?)?;
        image.page_size = template.page_size;
        image.header_version = args.header_version.unwrap_or(template.header_version);
        image.kernel_addr = template.kernel_addr;
        image.ramdisk_addr = template.ramdisk_addr;
        image.tags_addr = template.tags_addr;
        image.dtb_addr = template.dtb_addr;
        if args.cmdline.is_none() {
            image.cmdline = template.cmdline.clone();
        }
        if args.dtb.is_none() {
            image.dtb = template.dtb.clone();
        }
    }

    if image.kernel.is_empty() {
        return Err("内核为空".into());
    }
    // v0 模板里没有 dtb_addr；v2 头必须给一个非零地址，否则引导器认为没有设备树
    if image.header_version >= 2 && image.dtb_addr == 0 {
        image.dtb_addr = args.base.wrapping_add(args.dtb_offset);
    }
    image.ramdisk = match (&args.ramdisk, args.no_ramdisk) {
        // 空 ramdisk：让 DTB 段的偏移在两种 LK 算法下重合
        // （从 kernel 起始算 = 从镜像起始算 + page_size，ramdisk 为 0 时两者相等）
        (_, true) => Vec::new(),
        (Some(path), false) => read(path, "ramdisk")?,
        (None, false) => empty_ramdisk(),
    };
    if let Some(path) = &args.dtb {
        image.dtb = read(path, "设备树")?;
    }
    if image.dtb.is_empty() {
        return Err("缺少设备树：用 --dtb 指定，或用 --template 从原厂 boot.img 提取".into());
    }
    // Image.gz-dtb 布局（本机的原厂镜像就是这样）：内核段 = gzip(Image) + 裸 FDT，
    // LK 解压完 gzip 流后紧接着找 FDT 魔数。这是 msm8937 这类老平台的标准做法，
    // 独立 dtb 段（v2 头）或 QCDT 表都不是它们的默认路径。
    if args.append_dtb {
        if image.dtb.is_empty() {
            return Err("--append-dtb 需要同时给 --dtb".into());
        }
        let mut kernel = gzip_stored(&image.kernel);
        let gzip_len = kernel.len();
        kernel.extend_from_slice(&image.dtb);
        println!(
            "内核段 = gzip({} B) + 裸 FDT({} B) = {} B",
            gzip_len,
            image.dtb.len(),
            kernel.len()
        );
        image.kernel = kernel;
        // 设备树已经在内核段里，不再单独放 dtb 段
        image.dtb.clear();
        image.dtb_addr = 0;
    }
    // 裸 FDT 包成 QCDT：`fastboot boot` 时高通 LK 只认这种表，塞裸 FDT 会报
    // “dtb not found”。拿不到 msm-id 的（比如 QEMU 的 DTB）就保持裸 FDT。
    if !args.no_qcdt
        && !image.dtb.starts_with(b"QCDT")
        && let Some(wrapped) = wrap_qcdt(&image.dtb, image.page_size)
    {
        let entries = u32::from_le_bytes(wrapped[16..20].try_into().unwrap());
        println!(
            "设备树已包装为 QCDT 表（{entries} 项，{} 字节）",
            wrapped.len()
        );
        image.dtb = wrapped;
    }

    let bytes = image.build();
    fs::write(output, &bytes).map_err(|err| format!("写 {} 失败：{err}", output.display()))?;
    println!("已生成 {}", output.display());
    println!("  {} 字节", bytes.len());
    println!("  {}", image.describe());
    Ok(())
}

fn main() -> ExitCode {
    match parse_args().and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("mkbootimg: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> BootImage {
        // 造一个带 FDT 头的假设备树：v0 头没有 dtb_size，解析时靠它自己报长度
        let mut dtb = vec![0xcd; 300];
        dtb[..8].copy_from_slice(&[0xd0, 0x0d, 0xfe, 0xed, 0, 0, 0x01, 0x2c]);
        BootImage {
            page_size: 2048,
            header_version: 0,
            kernel_addr: 0x8000_8000,
            ramdisk_addr: 0x8100_0000,
            tags_addr: 0x8000_0100,
            dtb_addr: 0x81f0_0000,
            cmdline: "console=ttyMSM0,115200n8".into(),
            name: "MHK aarch64".into(),
            kernel: vec![0xab; 5000],
            ramdisk: empty_ramdisk(),
            dtb,
        }
    }

    #[test]
    fn header_roundtrip() {
        let image = sample();
        let bytes = image.build();
        let parsed = BootImage::parse(&bytes).expect("解析自己生成的镜像");
        assert_eq!(parsed.page_size, image.page_size);
        assert_eq!(parsed.kernel_addr, image.kernel_addr);
        assert_eq!(parsed.ramdisk_addr, image.ramdisk_addr);
        assert_eq!(parsed.tags_addr, image.tags_addr);
        assert_eq!(parsed.cmdline, image.cmdline);
        assert_eq!(parsed.kernel.len(), image.kernel.len());
        assert_eq!(parsed.ramdisk.len(), image.ramdisk.len());
        assert_eq!(parsed.dtb.len(), image.dtb.len());
        assert_eq!(bytes.len() % image.page_size, 0);
    }

    #[test]
    fn empty_ramdisk_is_valid_gzip() {
        let ramdisk = empty_ramdisk();
        assert_eq!(&ramdisk[..2], &[0x1f, 0x8b]);
        // gzip 尾部是 CRC32 与原始长度；原始长度应等于 512 字节对齐的 cpio
        let size = u32::from_le_bytes(ramdisk[ramdisk.len() - 4..].try_into().unwrap());
        assert_eq!(size % 512, 0);
        assert!(size >= 128);
    }
}
