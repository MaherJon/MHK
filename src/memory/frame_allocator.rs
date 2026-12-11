//! 物理帧分配器：位图实现，覆盖全部 `Usable` 内存区域。
//!
//! 4KiB 物理帧对应位图中 1 个 bit（1 = 已分配）。位图固定 512 个
//! u64 字 = 32768 帧 = 128 MiB，恰好覆盖 QEMU 默认内存容量；
//! 各 `Usable` 区域的帧按顺序拼接成「全局帧号」编址。
//! 初始化发生在内核堆之前，因此使用固定大小静态数组而非堆分配。
use bootloader::bootinfo::{MemoryMap, MemoryRegionType};
use spin::{Mutex, Once};
use x86_64::PhysAddr;
use x86_64::structures::paging::{FrameAllocator, PageSize, PhysFrame, Size4KiB};

/// 位图字数：512 * 64 bit = 32768 帧 = 128 MiB。
const BITMAP_WORDS: usize = 512;
/// 可登记的最大区域数。
const MAX_REGIONS: usize = 16;
/// 位图可管理的最大帧数。
const MAX_FRAMES: u64 = (BITMAP_WORDS * 64) as u64;

/// 一段可用物理内存区域。
#[derive(Clone, Copy)]
struct Region {
    /// 区域起始物理地址（4KiB 对齐）。
    start: PhysAddr,
    /// 区域内 4KiB 帧数。
    frames: u64,
}

struct BitmapFrameAllocator {
    regions: [Option<Region>; MAX_REGIONS],
    region_count: usize,
    /// 全局帧号位图（1 = 已分配）。全局帧号 = 各区域帧数依次累加编址。
    bitmap: [u64; BITMAP_WORDS],
    /// 可管理的总帧数。
    total: u64,
    /// 已分配帧数。
    allocated: u64,
}

impl BitmapFrameAllocator {
    const fn new() -> Self {
        BitmapFrameAllocator {
            regions: [None; MAX_REGIONS],
            region_count: 0,
            bitmap: [0; BITMAP_WORDS],
            total: 0,
            allocated: 0,
        }
    }

    /// 登记一段可用区域（超出位图容量时截断并告警）。
    fn add_region(&mut self, start_addr: u64, len: u64) {
        if self.region_count >= MAX_REGIONS {
            log::warn!("frame allocator: too many usable regions, region dropped");
            return;
        }
        let mut frames = len / Size4KiB::SIZE;
        if frames == 0 {
            return;
        }
        if self.total + frames > MAX_FRAMES {
            frames = MAX_FRAMES - self.total;
            log::warn!(
                "frame allocator: bitmap covers only {} MiB, region truncated",
                MAX_FRAMES * Size4KiB::SIZE / 1024 / 1024
            );
        }
        if frames == 0 {
            return;
        }
        self.regions[self.region_count] = Some(Region {
            start: PhysAddr::new(start_addr),
            frames,
        });
        self.region_count += 1;
        self.total += frames;
    }

    /// 全局帧号 -> 物理帧。
    fn frame_of(&self, index: usize) -> Option<PhysFrame<Size4KiB>> {
        let mut base = 0usize;
        for region in self
            .regions
            .iter()
            .take(self.region_count)
            .filter_map(|r| r.as_ref())
        {
            let frames = region.frames as usize;
            if index < base + frames {
                let offset = (index - base) as u64;
                return Some(PhysFrame::containing_address(
                    region.start + offset * Size4KiB::SIZE,
                ));
            }
            base += frames;
        }
        None
    }

    /// 物理帧 -> 全局帧号。
    fn index_of(&self, frame: PhysFrame<Size4KiB>) -> Option<usize> {
        let addr = frame.start_address().as_u64();
        let mut base = 0usize;
        for region in self
            .regions
            .iter()
            .take(self.region_count)
            .filter_map(|r| r.as_ref())
        {
            let start = region.start.as_u64();
            let end = start + region.frames * Size4KiB::SIZE;
            if addr >= start && addr < end {
                let offset = (addr - start) / Size4KiB::SIZE;
                return Some(base + offset as usize);
            }
            base += region.frames as usize;
        }
        None
    }

    /// 分配位图中第一个空闲帧。
    fn allocate(&mut self) -> Option<PhysFrame<Size4KiB>> {
        for (word_idx, word) in self.bitmap.iter_mut().enumerate() {
            if *word != u64::MAX {
                let bit = word.trailing_ones();
                let index = word_idx * 64 + bit as usize;
                if index as u64 >= self.total {
                    return None; // 位图尾部空洞：物理内存已耗尽
                }
                *word |= 1u64 << bit;
                self.allocated += 1;
                return self.frame_of(index);
            }
        }
        None
    }

    /// 回收帧（重复回收会被忽略并告警）。
    fn deallocate(&mut self, frame: PhysFrame<Size4KiB>) {
        let Some(index) = self.index_of(frame) else {
            log::warn!("frame allocator: dealloc of unmanaged frame {frame:#?}");
            return;
        };
        let mask = 1u64 << (index % 64);
        if self.bitmap[index / 64] & mask == 0 {
            log::warn!("frame allocator: double free of frame {frame:#?}");
            return;
        }
        self.bitmap[index / 64] &= !mask;
        self.allocated -= 1;
    }
}

static ALLOCATOR: Once<Mutex<BitmapFrameAllocator>> = Once::new();

/// 用 bootloader 的内存映射初始化位图分配器（登记全部 Usable 区域）。
pub fn init(memory_map: &MemoryMap) {
    ALLOCATOR.call_once(|| {
        let mut a = BitmapFrameAllocator::new();
        for region in memory_map.iter() {
            if region.region_type != MemoryRegionType::Usable {
                continue;
            }
            let start = region.range.start_addr();
            let len = region.range.end_addr() - start;
            a.add_region(start, len);
        }
        Mutex::new(a)
    });
    log::info!(
        "frame allocator ready (bitmap, {} usable 4KiB frames across {} region(s))",
        total_frames(),
        region_count()
    );
}

/// 全局帧分配入口。
pub fn alloc_frame() -> Option<PhysFrame<Size4KiB>> {
    ALLOCATOR.get()?.lock().allocate()
}

/// 全局帧回收入口。
pub fn dealloc_frame(frame: PhysFrame<Size4KiB>) {
    if let Some(a) = ALLOCATOR.get() {
        a.lock().deallocate(frame);
    }
}

/// 已分配帧数（统计用）。
pub fn allocated_frames() -> u64 {
    ALLOCATOR.get().map_or(0, |a| a.lock().allocated)
}

/// 可管理的帧总数（统计用）。
pub fn total_frames() -> u64 {
    ALLOCATOR.get().map_or(0, |a| a.lock().total)
}

/// 空闲帧数（统计用）。
pub fn free_frames() -> u64 {
    ALLOCATOR
        .get()
        .map_or(0, |a| a.lock().total - a.lock().allocated)
}

/// 已登记的可用区域数（统计用）。
pub fn region_count() -> usize {
    ALLOCATOR.get().map_or(0, |a| a.lock().region_count)
}

/// 供页表映射使用的 [`FrameAllocator`] 适配器（对接 x86_64 crate）。
pub struct GlobalFrameAlloc;

unsafe impl FrameAllocator<Size4KiB> for GlobalFrameAlloc {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        alloc_frame()
    }
}
