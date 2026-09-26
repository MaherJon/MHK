//! 页表管理：通过 bootloader 的物理内存全量映射访问活动页表。
//!
//! bootloader 开启 `map_physical_memory` 后，所有物理内存被映射到
//! `physical_memory_offset` 起的虚拟地址，因此可以用 CR3 + 偏移定位页表。
//! TODO: 支持创建独立地址空间（为用户态进程做准备）。
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{OffsetPageTable, PageTable};
use x86_64::VirtAddr;

use crate::sync::spinlock::SpinLock;

static MAPPER: SpinLock<Option<OffsetPageTable>> = SpinLock::new(None);

/// 初始化对活动页表的访问。
pub fn init(physical_memory_offset: u64) {
    let phys_offset = VirtAddr::new(physical_memory_offset);
    let l4_table = unsafe { active_level_4_table(phys_offset) };
    // SAFETY: 物理内存全量映射有效，且 L4 表确为当前活动的页表
    let mapper = unsafe { OffsetPageTable::new(l4_table, phys_offset) };
    *MAPPER.lock() = Some(mapper);
    log::info!(
        "paging ready (L4 frame @ phys {:#x})",
        Cr3::read().0.start_address().as_u64()
    );
}

/// 从 CR3 + 物理内存偏移获取活动 L4 页表。
///
/// SAFETY: 调用者需保证物理内存全量映射有效且生命周期为 'static。
unsafe fn active_level_4_table(physical_memory_offset: VirtAddr) -> &'static mut PageTable {
    let (l4_frame, _) = Cr3::read();
    let phys = l4_frame.start_address();
    let virt = physical_memory_offset + phys.as_u64();
    let page_table_ptr: *mut PageTable = virt.as_mut_ptr();
    unsafe { &mut *page_table_ptr }
}

/// 在锁保护下访问活动页表。
pub fn with_mapper<R>(f: impl FnOnce(&mut OffsetPageTable) -> R) -> R {
    let mut guard = MAPPER.lock();
    f(guard.as_mut().expect("paging not initialized"))
}
