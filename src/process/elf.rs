//! ELF64 加载器：把用户程序镜像装载进进程地址空间。
//!
//! 只支持本内核需要的子集：64 位小端、`ET_EXEC`（绝对地址链接，不重定位）、
//! `PT_LOAD` 段。装载分两步，是为了正确处理「多个段共享同一物理页」的情况
//! ——链接出来的 `.text` 只有 0x24 字节时，`.rodata` 紧跟在同一页里：
//! 1. 汇总所有段覆盖到的页（合并执行权限），逐页分配物理帧、清零、映射；
//! 2. 再按段把文件内容逐页拷进已映射的帧（走物理内存全量映射）。
use alloc::vec::Vec;
use x86_64::VirtAddr;
use x86_64::structures::paging::{PageSize, PageTableFlags, PhysFrame, Size4KiB};

use crate::memory::frame_allocator::alloc_frame;
use crate::memory::paging;
use crate::process::{Process, USER_STACK_TOP};

/// ELF 魔数（`\x7fELF`）。
const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
/// ELFCLASS64。
const ELFCLASS64: u8 = 2;
/// ELFDATA2LSB（小端）。
const ELFDATA2LSB: u8 = 1;
/// ET_EXEC：可执行文件，段地址即运行地址。
const ET_EXEC: u16 = 2;
/// PT_LOAD：可装载段。
const PT_LOAD: u32 = 1;
/// PF_X：段可执行。
const PF_X: u32 = 1;
/// ELF64 程序头固定长度。
const PH_SIZE: usize = 56;

/// 装载失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// 文件短于 ELF 头。
    TooShort,
    /// 魔数不匹配。
    BadMagic,
    /// 非 64 位 / 非小端。
    UnsupportedClass,
    /// 不是 `ET_EXEC`（本加载器不做重定位）。
    NotExecutable,
    /// 程序头表越界或表项长度异常。
    BadProgramHeaders,
    /// 段落在用户程序区间之外（会踩到栈或内核映射）。
    SegmentOutOfRange,
    /// 物理帧耗尽。
    OutOfMemory,
    /// 页表映射失败。
    MapFailed,
}

/// 装载结果。
#[derive(Debug, Clone, Copy)]
pub struct Image {
    /// 程序入口虚拟地址（`e_entry`）。
    pub entry: VirtAddr,
    /// 已装载的页数（诊断用）。
    pub pages: usize,
    /// 程序头表在内存中的地址（`e_phoff` 相对装载基址；Linux 的 `AT_PHDR`）。
    pub phdr: u64,
    /// 程序头表项大小（`e_phentsize`）。
    pub phentsize: u16,
    /// 程序头表项数量（`e_phnum`）。
    pub phnum: u16,
    /// 所有 `PT_LOAD` 段覆盖到的最高虚拟地址（页对齐前），用作 `brk` 起点。
    pub end: u64,
}

/// 一个 `PT_LOAD` 段的摘要。
struct Segment {
    /// 文件内偏移。
    offset: u64,
    /// 段虚拟地址。
    vaddr: u64,
    /// 文件中有内容的字节数。
    filesz: u64,
    /// 段占用内存字节数（≥ filesz，多出的部分按 0 填充）。
    memsz: u64,
    /// 是否可执行（决定页的 NX 位）。
    exec: bool,
}

/// 把 `image` 装载进 `process` 的地址空间，成功返回入口地址。
pub fn load(process: &Process, image: &[u8]) -> Result<Image, Error> {
    let header = Header::parse(image)?;
    let segments = header.segments(image)?;

    // 1) 汇总触达的页：同一页可能被多个段覆盖，执行权限按「或」合并
    //    （共享页里既有代码又有数据时，页必须可执行，否则代码跑不起来）
    let mut pages: Vec<(u64, bool)> = Vec::new();
    for seg in &segments {
        let start = seg.vaddr & !(Size4KiB::SIZE - 1);
        let end = (seg.vaddr + seg.memsz + Size4KiB::SIZE - 1) & !(Size4KiB::SIZE - 1);
        for addr in (start..end).step_by(Size4KiB::SIZE as usize) {
            match pages.iter_mut().find(|p| p.0 == addr) {
                Some(p) => p.1 |= seg.exec,
                None => pages.push((addr, seg.exec)),
            }
        }
    }

    // 2) 逐页分配、清零、映射（数据页加 NX）
    let mut frames: Vec<(u64, PhysFrame<Size4KiB>)> = Vec::with_capacity(pages.len());
    for &(addr, exec) in &pages {
        let frame = alloc_frame().ok_or(Error::OutOfMemory)?;
        paging::zero_frame(frame);
        let extra = if exec {
            PageTableFlags::empty()
        } else {
            PageTableFlags::NO_EXECUTE
        };
        process
            .address_space()
            .map_user_page(VirtAddr::new(addr), frame, extra)
            .map_err(|_| Error::MapFailed)?;
        frames.push((addr, frame));
    }

    // 3) 逐段拷贝文件内容（bss 部分已由清零保证）
    for seg in &segments {
        let file_end = seg.vaddr + seg.filesz;
        let mut addr = seg.vaddr;
        while addr < file_end {
            let page_addr = addr & !(Size4KiB::SIZE - 1);
            let in_page = addr - page_addr;
            let n = (file_end - addr).min(Size4KiB::SIZE - in_page);
            let frame = frames
                .iter()
                .find(|(p, _)| *p == page_addr)
                .map(|(_, f)| *f)
                .ok_or(Error::MapFailed)?;
            let dst = phys_addr_of(frame)? + in_page;
            let src_off = (seg.offset + (addr - seg.vaddr)) as usize;
            let src = image
                .get(src_off..src_off + n as usize)
                .ok_or(Error::BadProgramHeaders)?;
            // SAFETY: dst 位于已分配的帧内（in_page + n ≤ 一页），src 已校验范围
            unsafe {
                core::ptr::copy_nonoverlapping(src.as_ptr(), dst.as_mut_ptr::<u8>(), n as usize);
            }
            addr += n;
        }
    }

    // 装载基址 = 最低段的「虚拟地址 - 文件偏移」；程序头表就落在这里 + e_phoff
    // （Linux 的 auxv 需要 AT_PHDR 指向已映射的只读页）
    let load_base = segments
        .iter()
        .min_by_key(|s| s.vaddr)
        .map(|s| s.vaddr - s.offset)
        .unwrap_or(0);
    let end = segments
        .iter()
        .map(|s| s.vaddr + s.memsz)
        .max()
        .unwrap_or(header.entry);
    log::info!(
        "process `{}` loaded: entry {:#x}, {} segment(s), {} page(s)",
        process.name,
        header.entry,
        segments.len(),
        frames.len()
    );
    Ok(Image {
        entry: VirtAddr::new(header.entry),
        pages: frames.len(),
        phdr: load_base + header.phoff,
        phentsize: header.phentsize,
        phnum: header.phnum,
        end,
    })
}

/// 已解析的 ELF 头。
struct Header {
    entry: u64,
    phoff: u64,
    phnum: u16,
    phentsize: u16,
}

impl Header {
    fn parse(image: &[u8]) -> Result<Self, Error> {
        if image.len() < 64 {
            return Err(Error::TooShort);
        }
        if image[0..4] != ELF_MAGIC {
            return Err(Error::BadMagic);
        }
        if image[4] != ELFCLASS64 || image[5] != ELFDATA2LSB {
            return Err(Error::UnsupportedClass);
        }
        if u16_at(image, 16).ok_or(Error::TooShort)? != ET_EXEC {
            return Err(Error::NotExecutable);
        }
        Ok(Header {
            entry: u64_at(image, 24).ok_or(Error::TooShort)?,
            phoff: u64_at(image, 32).ok_or(Error::TooShort)?,
            phentsize: u16_at(image, 54).ok_or(Error::TooShort)?,
            phnum: u16_at(image, 56).ok_or(Error::TooShort)?,
        })
    }

    /// 抽取所有 `PT_LOAD` 段，并校验它们落在用户程序区间内。
    fn segments(&self, image: &[u8]) -> Result<Vec<Segment>, Error> {
        if usize::from(self.phentsize) != PH_SIZE {
            return Err(Error::BadProgramHeaders);
        }
        let table_len = u64::from(self.phnum) * PH_SIZE as u64;
        let table = image
            .get(self.phoff as usize..)
            .and_then(|rest| rest.get(..table_len as usize))
            .ok_or(Error::BadProgramHeaders)?;

        let mut segments = Vec::new();
        for i in 0..usize::from(self.phnum) {
            let ph = &table[i * PH_SIZE..(i + 1) * PH_SIZE];
            if u32_at(ph, 0).ok_or(Error::BadProgramHeaders)? != PT_LOAD {
                continue;
            }
            let flags = u32_at(ph, 4).ok_or(Error::BadProgramHeaders)?;
            let seg = Segment {
                offset: u64_at(ph, 8).ok_or(Error::BadProgramHeaders)?,
                vaddr: u64_at(ph, 16).ok_or(Error::BadProgramHeaders)?,
                filesz: u64_at(ph, 32).ok_or(Error::BadProgramHeaders)?,
                memsz: u64_at(ph, 40).ok_or(Error::BadProgramHeaders)?,
                exec: flags & PF_X != 0,
            };
            // 段必须整段落在用户区间 [USER_SPACE_LOW_BASE, USER_STACK_TOP) 内：
            // 越界的段会覆盖内核镜像/引导栈或用户栈
            if seg.vaddr < paging::USER_SPACE_LOW_BASE || seg.vaddr + seg.memsz > USER_STACK_TOP {
                return Err(Error::SegmentOutOfRange);
            }
            segments.push(seg);
        }
        Ok(segments)
    }
}

/// 物理帧起始地址对应的全量映射虚拟地址。
fn phys_addr_of(frame: PhysFrame<Size4KiB>) -> Result<VirtAddr, Error> {
    paging::phys_to_virt(frame.start_address()).ok_or(Error::MapFailed)
}

fn u16_at(bytes: &[u8], off: usize) -> Option<u16> {
    bytes
        .get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(bytes: &[u8], off: usize) -> Option<u32> {
    bytes
        .get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64_at(bytes: &[u8], off: usize) -> Option<u64> {
    bytes.get(off..off + 8).map(|s| {
        let mut buf = [0u8; 8];
        buf.copy_from_slice(s);
        u64::from_le_bytes(buf)
    })
}
