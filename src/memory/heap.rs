//! 内核堆：基于 linked_list_allocator 的 GlobalAlloc，支持按需增长。
//!
//! 初始映射 [`HEAP_SIZE`]；空间不足时通过 [`grow`] 继续映射页，
//! 上限 [`HEAP_MAX_SIZE`]（虚拟地址区间在启动时一次性预留）。
use core::sync::atomic::{AtomicUsize, Ordering};
use linked_list_allocator::LockedHeap;
use x86_64::VirtAddr;
use x86_64::structures::paging::mapper::MapToError;
use x86_64::structures::paging::{Mapper, Page, PageSize, PageTableFlags, Size4KiB};

use crate::memory::frame_allocator::{GlobalFrameAlloc, alloc_frame};
use crate::memory::paging;

/// 内核堆起始虚拟地址（选一段不与内核/物理映射冲突的区域）。
pub const HEAP_START: usize = 0x_4444_4444_0000;
/// 初始映射大小。
pub const HEAP_SIZE: usize = 256 * 1024;
/// 堆的最大尺寸（页粒度向上增长到此为止）。
pub const HEAP_MAX_SIZE: usize = 4 * 1024 * 1024;

/// 当前已映射的堆末尾（相对 HEAP_START 的字节偏移，页对齐）。
static MAPPED_END: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

/// 映射 [HEAP_START+start_off, HEAP_START+end_off) 的页。
///
/// 两个偏移都必须页对齐（调用方保证）。
fn map_range(start_off: usize, end_off: usize) -> Result<(), MapToError<Size4KiB>> {
    let start_page =
        Page::<Size4KiB>::containing_address(VirtAddr::new((HEAP_START + start_off) as u64));
    let end_page =
        Page::<Size4KiB>::containing_address(VirtAddr::new((HEAP_START + end_off - 1) as u64));

    paging::with_mapper(|mapper| -> Result<(), MapToError<Size4KiB>> {
        for page in Page::<Size4KiB>::range_inclusive(start_page, end_page) {
            let frame = alloc_frame().ok_or(MapToError::FrameAllocationFailed)?;
            let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
            // SAFETY: 帧来自物理帧分配器，且只在此处映射到该虚拟页
            unsafe { mapper.map_to(page, frame, flags, &mut GlobalFrameAlloc)? }.flush();
        }
        Ok(())
    })
}

/// 映射初始堆区域并初始化全局分配器。
pub fn init() -> Result<(), MapToError<Size4KiB>> {
    map_range(0, HEAP_SIZE)?;
    // SAFETY: [HEAP_START, HEAP_START + HEAP_SIZE) 已映射且专用于堆
    unsafe { ALLOCATOR.lock().init(HEAP_START as *mut u8, HEAP_SIZE) };
    MAPPED_END.store(HEAP_SIZE, Ordering::Relaxed);
    log::info!(
        "kernel heap initialized ({} KiB @ {HEAP_START:#x})",
        HEAP_SIZE / 1024
    );
    Ok(())
}

/// 按需扩展堆（页粒度向上取整）；成功返回扩展后的总大小。
///
/// # Safety（契约层面）
/// 必须在「新区域尚未被任何分配器使用」时调用；扩展后新页归堆所有。
pub fn grow(bytes: usize) -> Option<usize> {
    let old = MAPPED_END.load(Ordering::Relaxed);
    let new = VirtAddr::new((HEAP_START + old + bytes) as u64)
        .align_up(Size4KiB::SIZE)
        .as_u64() as usize
        - HEAP_START;
    if new > HEAP_MAX_SIZE {
        log::error!("heap grow: request exceeds max size {HEAP_MAX_SIZE:#x}");
        return None;
    }

    if let Err(e) = map_range(old, new) {
        log::error!("heap grow: mapping failed: {e:?}");
        return None;
    }
    // SAFETY: [HEAP_START+old, HEAP_START+new) 刚刚映射完成，
    // 紧跟在原堆区间之后，符合 Heap::extend 的前置条件
    unsafe { ALLOCATOR.lock().extend(new - old) };
    MAPPED_END.store(new, Ordering::Relaxed);
    log::info!(
        "kernel heap grown: {} KiB -> {} KiB",
        old / 1024,
        new / 1024
    );
    Some(new)
}

/// 当前堆空闲字节数。
pub fn free() -> usize {
    ALLOCATOR.lock().free()
}
