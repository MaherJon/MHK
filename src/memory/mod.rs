//! 内存管理：物理帧分配 -> 页表访问 -> 内核堆。
pub mod frame_allocator;
pub mod heap;
pub mod paging;

use bootloader::bootinfo::BootInfo;

/// 按依赖顺序初始化内存子系统。
pub fn init(boot_info: &'static BootInfo) {
    // 1. 物理帧分配器（依赖 bootloader 的内存映射）
    frame_allocator::init(&boot_info.memory_map);
    // 2. 页表管理（依赖 map_physical_memory 的全量物理映射）
    paging::init(boot_info.physical_memory_offset);
    // 3. 内核堆（需要帧分配器 + 页表）
    heap::init().expect("kernel heap initialization failed");
    log::info!(
        "memory subsystem ready (heap {:#x}..{:#x}, {} KiB)",
        heap::HEAP_START,
        heap::HEAP_START + heap::HEAP_SIZE,
        heap::HEAP_SIZE / 1024
    );
}
