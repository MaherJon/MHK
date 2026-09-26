//! 物理帧分配器：从 bootloader 提供的内存映射中分配 4KiB 物理帧。
//!
//! 当前实现为线性（bump）分配器：只在最大的 `Usable` 区域上顺序推进。
//! TODO: 改为位图分配器，支持多区域与 `dealloc` 回收。
use bootloader::bootinfo::{MemoryMap, MemoryRegionType};
use spin::{Mutex, Once};
use x86_64::PhysAddr;
use x86_64::structures::paging::{FrameAllocator, PageSize, PhysFrame, Size4KiB};

struct LinearFrameAllocator {
    /// 下一个待分配帧的物理地址。
    next: PhysAddr,
    /// 可用区域的结束地址（独占）。
    end: PhysAddr,
    /// 区域内的总帧数。
    available: u64,
    /// 已分配帧数。
    allocated: u64,
}

impl LinearFrameAllocator {
    fn allocate(&mut self) -> Option<PhysFrame<Size4KiB>> {
        if self.next >= self.end {
            // TODO: 物理内存耗尽时的回收 / 交换策略
            return None;
        }
        let frame = PhysFrame::containing_address(self.next);
        self.next += Size4KiB::SIZE;
        self.allocated += 1;
        Some(frame)
    }
}

static ALLOCATOR: Once<Mutex<LinearFrameAllocator>> = Once::new();

/// 用 bootloader 的内存映射初始化分配器（选取最大的可用区域）。
pub fn init(memory_map: &MemoryMap) {
    ALLOCATOR.call_once(|| {
        // 找出最大的 Usable 区域
        let mut best: Option<(u64, u64)> = None; // (长度, 起始地址)
        for region in memory_map.iter() {
            if region.region_type != MemoryRegionType::Usable {
                continue;
            }
            let len = region.range.end_addr() - region.range.start_addr();
            if best.is_none_or(|(best_len, _)| len > best_len) {
                best = Some((len, region.range.start_addr()));
            }
        }
        let (len, start_addr) = best.expect("no usable physical memory region found");
        Mutex::new(LinearFrameAllocator {
            next: PhysAddr::new(start_addr),
            end: PhysAddr::new(start_addr + len),
            available: len / Size4KiB::SIZE,
            allocated: 0,
        })
    });
    log::info!(
        "frame allocator ready ({} usable 4KiB frames)",
        total_frames()
    );
}

/// 全局帧分配入口。
pub fn alloc_frame() -> Option<PhysFrame<Size4KiB>> {
    ALLOCATOR.get()?.lock().allocate()
}

/// 已分配帧数（统计用）。
pub fn allocated_frames() -> u64 {
    ALLOCATOR.get().map_or(0, |a| a.lock().allocated)
}

/// 可用帧总数（统计用）。
pub fn total_frames() -> u64 {
    ALLOCATOR.get().map_or(0, |a| a.lock().available)
}

/// 供页表映射使用的 [`FrameAllocator`] 适配器（对接 x86_64 crate）。
pub struct GlobalFrameAlloc;

unsafe impl FrameAllocator<Size4KiB> for GlobalFrameAlloc {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        alloc_frame()
    }
}
