//! 页表管理：通过 bootloader 的物理内存全量映射访问活动页表。
//!
//! bootloader 开启 `map_physical_memory` 后，所有物理内存被映射到
//! `physical_memory_offset` 起的虚拟地址，因此可以用 CR3 + 偏移定位页表。
//! [`AddressSpace`] 为将来 ring3 用户进程提供独立地址空间的地基
//! （新 L4 表 + 内核半区共享）。
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::{OffsetPageTable, PageTable, PhysFrame, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

use crate::sync::spinlock::SpinLock;

static MAPPER: SpinLock<Option<OffsetPageTable>> = SpinLock::new(None);
/// 物理内存全量映射的虚拟地址偏移（init 时记录）。
static PHYS_OFFSET: AtomicU64 = AtomicU64::new(0);

/// 初始化对活动页表的访问。
pub fn init(physical_memory_offset: u64) {
    PHYS_OFFSET.store(physical_memory_offset, Ordering::Relaxed);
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

/// 物理地址 -> 全量映射区的虚拟地址（未初始化或越界时返回 None）。
///
/// 供需要直接读写某一物理帧的子系统（如 IPC 共享帧块）使用。
pub fn phys_to_virt(phys: PhysAddr) -> Option<VirtAddr> {
    let offset = PHYS_OFFSET.load(Ordering::Relaxed);
    if offset == 0 {
        return None;
    }
    Some(VirtAddr::new(offset) + phys.as_u64())
}

/// 在锁保护下访问活动页表。
pub fn with_mapper<R>(f: impl FnOnce(&mut OffsetPageTable) -> R) -> R {
    let mut guard = MAPPER.lock();
    f(guard.as_mut().expect("paging not initialized"))
}

/// 独立地址空间：新 L4 页表，内核半区（256..512）与当前共享，
/// 用户半区（0..256）清零。为后续 ring3 用户进程预留。
pub struct AddressSpace {
    l4_frame: PhysFrame<Size4KiB>,
}

impl AddressSpace {
    /// 以当前活动地址空间为模板创建新地址空间。
    ///
    /// L4 表整帧清零后拷贝内核半区：内核映射在所有地址空间中
    /// 共享同一组上层页表；用户半区留空待进程建立自己的映射。
    pub fn new() -> Option<Self> {
        let l4_frame = crate::memory::frame_allocator::alloc_frame()?;
        let table: &'static mut PageTable = {
            let virt = phys_to_virt(l4_frame.start_address())?;
            // SAFETY: 全量映射区内新分配帧的地址，且该帧专用于本 L4 表
            unsafe { &mut *(virt.as_mut_ptr()) }
        };

        // 整表清零（用户半区留空；同时清掉帧内残留数据）
        for entry in table.iter_mut() {
            entry.set_unused();
        }
        // 拷贝内核半区（256..512）
        let (active_l4, _) = Cr3::read();
        let active: &PageTable = {
            let virt = phys_to_virt(active_l4.start_address())?;
            // SAFETY: 当前活动 L4 表位于全量映射区内
            unsafe { &*virt.as_ptr() }
        };
        for i in 256..512 {
            table[i] = active[i].clone();
        }

        Some(AddressSpace { l4_frame })
    }

    /// 该地址空间的 L4 物理帧（诊断用）。
    pub fn l4_frame(&self) -> PhysFrame<Size4KiB> {
        self.l4_frame
    }

    /// 激活该地址空间（写入 CR3，TLB 全量刷新）。
    ///
    /// # Safety
    /// 调用者必须保证目标地址空间的内核半区映射有效，且切换后
    /// 当前执行流的栈/代码在该地址空间中仍然可达。
    pub unsafe fn activate(&self) {
        unsafe { Cr3::write(self.l4_frame, Cr3Flags::empty()) };
    }
}
