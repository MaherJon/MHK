//! 页表管理：通过 bootloader 的物理内存全量映射访问活动页表。
//!
//! bootloader 开启 `map_physical_memory` 后，所有物理内存被映射到
//! `physical_memory_offset` 起的虚拟地址，因此可以用 CR3 + 偏移定位页表。
//! [`AddressSpace`] 为将来 ring3 用户进程提供独立地址空间的地基
//! （新 L4 表 + 内核半区共享）。
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Once;
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::mapper::MapToError;
use x86_64::structures::paging::{
    Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

use crate::memory::frame_allocator::GlobalFrameAlloc;
use crate::sync::spinlock::SpinLock;

static MAPPER: SpinLock<Option<OffsetPageTable>> = SpinLock::new(None);
/// 物理内存全量映射的虚拟地址偏移（init 时记录）。
static PHYS_OFFSET: AtomicU64 = AtomicU64::new(0);
/// 内核启动时的 L4 物理帧（bootstrap 地址空间），切回时据此恢复 CR3。
static BOOT_L4: Once<PhysFrame<Size4KiB>> = Once::new();

/// 用户进程虚拟地址区间的下界（16 TiB，L4 索引 32）。
///
/// 用户空间刻意避开低地址：内核镜像被 bootloader 加载在数 MiB 处，
/// 物理内存全量映射区在 TiB 量级，二者都落在「低半区」。给用户进程
/// 单独划出一段远离它们的区间，进程地址空间就能只复制内核需要的
/// 那几个 L4 表项，而不必担心与用户映射共用上层页表。
pub const USER_SPACE_BASE: u64 = 0x_1000_0000_0000;
/// 用户进程虚拟地址区间的上界（不含，32 TiB）。
pub const USER_SPACE_END: u64 = 0x_2000_0000_0000;

/// 初始化对活动页表的访问。
pub fn init(physical_memory_offset: u64) {
    PHYS_OFFSET.store(physical_memory_offset, Ordering::Relaxed);
    let phys_offset = VirtAddr::new(physical_memory_offset);
    let l4_table = unsafe { active_level_4_table(phys_offset) };
    // SAFETY: 物理内存全量映射有效，且 L4 表确为当前活动的页表
    let mapper = unsafe { OffsetPageTable::new(l4_table, phys_offset) };
    *MAPPER.lock() = Some(mapper);
    let (boot_l4, _) = Cr3::read();
    BOOT_L4.call_once(|| boot_l4);
    log::info!(
        "paging ready (L4 frame @ phys {:#x})",
        boot_l4.start_address().as_u64()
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

/// 内核启动地址空间（bootstrap 的 L4 物理帧）。
pub fn boot_l4() -> PhysFrame<Size4KiB> {
    *BOOT_L4.get().expect("paging not initialized")
}

/// 把 CR3 切到目标地址空间；`None` 表示切回内核启动地址空间。
///
/// 调度器在每次上下文切换前调用：线程的内核栈在堆上（内核半区），
/// 所有地址空间共享同一组内核上层页表，因此「切 CR3 后再换栈」安全。
/// 与当前 CR3 相同时直接返回，避免无谓的 TLB 全量刷新。
pub fn activate_address_space(target: Option<PhysFrame<Size4KiB>>) {
    let target = target.unwrap_or_else(boot_l4);
    if Cr3::read().0 == target {
        return;
    }
    // SAFETY: 目标地址空间的低半区包含内核镜像与物理内存全量映射
    // （见 AddressSpace::new），内核半区与当前共享，切换后当前执行流可达
    unsafe { Cr3::write(target, Cr3Flags::empty()) };
}

/// 在**指定** L4 页表上映射一页（不要求它当前处于激活状态）。
///
/// 页表本身通过物理内存全量映射访问，所以即使该地址空间未激活也能改；
/// 仅当它恰好是活动地址空间时才需要刷新 TLB。
pub fn map_in_l4(
    l4_frame: PhysFrame<Size4KiB>,
    page: Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: PageTableFlags,
) -> Result<(), MapToError<Size4KiB>> {
    let phys_offset = VirtAddr::new(PHYS_OFFSET.load(Ordering::Relaxed));
    let virt = phys_to_virt(l4_frame.start_address()).expect("paging not initialized");
    // SAFETY: `l4_frame` 是某地址空间的 L4 帧，位于全量映射区内；
    // OffsetPageTable 只在映射/查询时按需访问页表帧，不会长期持有
    let table: &'static mut PageTable = unsafe { &mut *(virt.as_mut_ptr()) };
    let mut mapper = unsafe { OffsetPageTable::new(table, phys_offset) };
    // SAFETY: 目标页在该地址空间中未映射（调用方保证），帧来自帧分配器
    let flush = unsafe { mapper.map_to(page, frame, flags, &mut GlobalFrameAlloc) }?;
    if Cr3::read().0 == l4_frame {
        flush.flush();
    } else {
        // 非活动地址空间：硬件 TLB 里不可能有它的表项，无需刷新
        flush.ignore();
    }
    Ok(())
}

/// 独立地址空间：新 L4 页表，共享内核映射、独占用户映射。
pub struct AddressSpace {
    l4_frame: PhysFrame<Size4KiB>,
}

impl AddressSpace {
    /// 以当前活动地址空间为模板创建新地址空间。
    ///
    /// L4 表整帧清零后复制两类表项：
    /// - 高半区（256..512）整段复制：内核代码/堆等映射在所有地址空间中
    ///   共享同一组上层页表；
    /// - 低半区中「已存在且不带 USER 位」的表项：bootloader 把内核镜像
    ///   加载在数 MiB 处、把物理内存全量映射放在 TiB 级地址，两者都在
    ///   低半区。不复制它们，切 CR3 后内核会立刻失去自己的代码与 physmap。
    ///
    /// 用户映射一律落在 [`USER_SPACE_BASE`]（16 TiB，L4 索引 32）之后，
    /// 且带 USER 位，因此永远不会被复制进新地址空间——这就是隔离的由来。
    pub fn new() -> Option<Self> {
        let l4_frame = crate::memory::frame_allocator::alloc_frame()?;
        let table: &'static mut PageTable = {
            let virt = phys_to_virt(l4_frame.start_address())?;
            // SAFETY: 全量映射区内新分配帧的地址，且该帧专用于本 L4 表
            unsafe { &mut *(virt.as_mut_ptr()) }
        };

        // 整表清零（同时清掉帧内残留数据）
        for entry in table.iter_mut() {
            entry.set_unused();
        }
        let (active_l4, _) = Cr3::read();
        let active: &PageTable = {
            let virt = phys_to_virt(active_l4.start_address())?;
            // SAFETY: 当前活动 L4 表位于全量映射区内
            unsafe { &*virt.as_ptr() }
        };
        // 低半区：只复制内核自己的表项（不带 USER 位）
        for i in 0..256 {
            let entry = &active[i];
            if entry.is_unused() || entry.flags().contains(PageTableFlags::USER_ACCESSIBLE) {
                continue;
            }
            table[i] = entry.clone();
        }
        // 高半区：整段共享
        for i in 256..512 {
            table[i] = active[i].clone();
        }

        Some(AddressSpace { l4_frame })
    }

    /// 该地址空间的 L4 物理帧（诊断/调度器切 CR3 用）。
    pub fn l4_frame(&self) -> PhysFrame<Size4KiB> {
        self.l4_frame
    }

    /// 把一页用户内存映射到 `virt`（页对齐）。
    ///
    /// `extra` 用于追加 `NO_EXECUTE` 之类的标志；`PRESENT`/`WRITABLE`/
    /// `USER_ACCESSIBLE` 由本函数统一加上，避免调用方漏掉 USER 位导致
    /// 用户态一访问就缺页。
    pub fn map_user_page(
        &self,
        virt: VirtAddr,
        frame: PhysFrame<Size4KiB>,
        extra: PageTableFlags,
    ) -> Result<(), MapToError<Size4KiB>> {
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
            | extra;
        let page = Page::<Size4KiB>::containing_address(virt);
        map_in_l4(self.l4_frame, page, frame, flags)
    }
}
