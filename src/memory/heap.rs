//! 内核堆：基于 linked_list_allocator 的 GlobalAlloc。
use linked_list_allocator::LockedHeap;
use x86_64::structures::paging::mapper::MapToError;
use x86_64::structures::paging::{Mapper, Page, PageTableFlags, Size4KiB};
use x86_64::VirtAddr;

use crate::memory::frame_allocator::{alloc_frame, GlobalFrameAlloc};
use crate::memory::paging;

/// 内核堆起始虚拟地址（选一段不与内核/物理映射冲突的区域）。
pub const HEAP_START: usize = 0x_4444_4444_0000;
/// 内核堆大小：100 KiB。TODO: 支持按需增长。
pub const HEAP_SIZE: usize = 100 * 1024;

#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

/// 映射堆区域的页并初始化全局分配器。
pub fn init() -> Result<(), MapToError<Size4KiB>> {
    let heap_start = VirtAddr::new(HEAP_START as u64);
    let heap_end = heap_start + HEAP_SIZE as u64 - 1u64;
    let start_page = Page::<Size4KiB>::containing_address(heap_start);
    let end_page = Page::<Size4KiB>::containing_address(heap_end);

    paging::with_mapper(|mapper| -> Result<(), MapToError<Size4KiB>> {
        for page in Page::<Size4KiB>::range_inclusive(start_page, end_page) {
            let frame = alloc_frame().ok_or(MapToError::FrameAllocationFailed)?;
            let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
            // SAFETY: 帧来自物理帧分配器，且只在此处映射到该虚拟页
            unsafe { mapper.map_to(page, frame, flags, &mut GlobalFrameAlloc)? }.flush();
        }
        Ok(())
    })?;

    // SAFETY: [HEAP_START, HEAP_START + HEAP_SIZE) 已映射且专用于堆
    unsafe { ALLOCATOR.lock().init(HEAP_START as *mut u8, HEAP_SIZE) };
    log::info!("kernel heap initialized ({} KiB @ {HEAP_START:#x})", HEAP_SIZE / 1024);
    Ok(())
}
