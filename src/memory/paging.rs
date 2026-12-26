//! 页表管理：通过 bootloader 的物理内存全量映射访问活动页表。
//!
//! bootloader 开启 `map_physical_memory` 后，所有物理内存被映射到
//! `physical_memory_offset` 起的虚拟地址，因此可以用 CR3 + 偏移定位页表。
//! [`AddressSpace`] 为将来 ring3 用户进程提供独立地址空间的地基
//! （新 L4 表 + 内核半区共享）。
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Once;
use x86_64::instructions::tlb;
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::mapper::MapToError;
use x86_64::structures::paging::page_table::PageTableEntry;
use x86_64::structures::paging::{
    Mapper, OffsetPageTable, Page, PageSize, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

use crate::memory::frame_allocator::{GlobalFrameAlloc, alloc_frame};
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

/// 用户可访问的最低虚拟地址（256 MiB）。
///
/// [`USER_SPACE_BASE`]（16 TiB）仍是本内核自有用户程序的装载基址，但
/// **32 位小代码模型**的静态程序（例如主机 gcc 静态链接的 glibc）必须
/// 装载在 4 GiB 以下：`R_X86_64_32` 绝对重定位要求符号地址落在 32 位内。
/// 因此低地址区间也对用户开放，只保留内核镜像 / 引导栈 / VGA / 物理映射
/// 所在的头部不被 ELF 段触达。
///
/// 低半区的页表树是从内核启动地址空间**共享**过来的（见
/// [`AddressSpace::new`]），直接往里写映射会污染内核自己的页表，所以
/// [`AddressSpace::map_user_page`] 在触达共享表时先做写时克隆。
pub const USER_SPACE_LOW_BASE: u64 = 0x1000_0000;

/// 把一个 4 KiB 物理帧清零（新分配的页表帧与匿名用户页都依赖这一点）。
pub fn zero_frame(frame: PhysFrame<Size4KiB>) {
    let Some(dst) = phys_to_virt(frame.start_address()) else {
        return;
    };
    // SAFETY: 帧由分配器独占分配，整页可写
    unsafe { core::ptr::write_bytes(dst.as_mut_ptr::<u8>(), 0, Size4KiB::SIZE as usize) };
}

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

/// 用户页映射失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    /// 物理帧耗尽。
    OutOfMemory,
    /// 该虚拟页已经映射。
    AlreadyMapped,
    /// 地址未页对齐 / 落在共享的大页区间内。
    BadAddress,
}

/// 独立地址空间：新 L4 页表，共享内核映射、独占用户映射。
pub struct AddressSpace {
    l4_frame: PhysFrame<Size4KiB>,
    /// 本地址空间私有的中间页表帧（新建或从共享树克隆而来）。
    ///
    /// 低半区的 L3/L2/L1 表是从内核启动地址空间共享过来的；一旦要在某个
    /// 1 GiB / 2 MiB 区间内写入用户映射，就必须先把该层表**克隆**成私有，
    /// 否则会改到内核自己的页表。本列表是「这个子表已经私有」的判据。
    private: SpinLock<Vec<PhysFrame<Size4KiB>>>,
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
    /// 用户映射要么落在 [`USER_SPACE_BASE`]（16 TiB）之后的独立子树，
    /// 要么落在低半区但通过写时克隆变成私有子树——两条路径都不会让一个
    /// 进程看见另一个进程的页。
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

        Some(AddressSpace {
            l4_frame,
            private: SpinLock::new(Vec::new()),
        })
    }

    /// 该地址空间的 L4 物理帧（诊断/调度器切 CR3 用）。
    pub fn l4_frame(&self) -> PhysFrame<Size4KiB> {
        self.l4_frame
    }

    /// 全量映射区里访问一帧页表。
    fn table_of(&self, frame: PhysFrame<Size4KiB>) -> Result<&'static mut PageTable, MapError> {
        let virt = phys_to_virt(frame.start_address()).ok_or(MapError::BadAddress)?;
        // SAFETY: frame 是页表帧，位于 physmap 内且按 4 KiB 对齐
        Ok(unsafe { &mut *(virt.as_mut_ptr::<PageTable>()) })
    }

    /// 取子层页表；共享表先克隆成私有再返回。
    ///
    /// 这是「低地址用户映射」的关键一步：进程的 L4 里指向内核 L3/L2/L1 的
    /// 表项与启动地址空间共用同一批物理帧，直接改会让内核自己也看到用户页
    /// （甚至把用户页当成内核页）。克隆只复制该层 512 个表项，深层仍共享，
    /// 因此代价是每触达一个新区间多 1~2 帧。
    fn ensure_table(&self, entry: &mut PageTableEntry) -> Result<PhysFrame<Size4KiB>, MapError> {
        let table_flags =
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
        if entry.is_unused() {
            let frame = alloc_frame().ok_or(MapError::OutOfMemory)?;
            zero_frame(frame);
            self.private.lock_irqsave().push(frame);
            entry.set_frame(frame, table_flags);
            return Ok(frame);
        }
        if entry.flags().contains(PageTableFlags::HUGE_PAGE) {
            // 大页无法在中间插入更细的映射：本内核的用户区不会与 2 MiB 大页重叠
            return Err(MapError::BadAddress);
        }
        let child = PhysFrame::containing_address(entry.addr());
        if self.private.lock_irqsave().contains(&child) {
            return Ok(child);
        }
        // 共享表：克隆一份私有副本，再把父表项指向副本
        let clone = self.clone_table(child)?;
        entry.set_frame(clone, table_flags);
        Ok(clone)
    }

    /// 复制一整张页表帧，并把副本登记为本地址空间私有。
    fn clone_table(&self, src: PhysFrame<Size4KiB>) -> Result<PhysFrame<Size4KiB>, MapError> {
        let dst = alloc_frame().ok_or(MapError::OutOfMemory)?;
        let src_virt = phys_to_virt(src.start_address()).ok_or(MapError::BadAddress)?;
        let dst_virt = phys_to_virt(dst.start_address()).ok_or(MapError::BadAddress)?;
        // SAFETY: 两个帧都在 physmap 内且互不重叠（dst 刚分配）
        unsafe {
            core::ptr::copy_nonoverlapping(
                src_virt.as_ptr::<u8>(),
                dst_virt.as_mut_ptr::<u8>(),
                Size4KiB::SIZE as usize,
            );
        }
        self.private.lock_irqsave().push(dst);
        Ok(dst)
    }

    /// 是否需要刷新 TLB（只有改到活动地址空间才需要）。
    fn is_active(&self) -> bool {
        Cr3::read().0 == self.l4_frame
    }

    /// 把一页用户内存映射到 `virt`（页对齐）。
    ///
    /// `extra` 用于追加 `NO_EXECUTE` 之类的标志；`PRESENT`/`WRITABLE`/
    /// `USER_ACCESSIBLE` 由本函数统一加上，避免调用方漏掉 USER 位导致
    /// 用户态一访问就缺页。低半区地址会自动触发共享页表的写时克隆。
    pub fn map_user_page(
        &self,
        virt: VirtAddr,
        frame: PhysFrame<Size4KiB>,
        extra: PageTableFlags,
    ) -> Result<(), MapError> {
        if !virt.is_aligned(Size4KiB::SIZE) {
            return Err(MapError::BadAddress);
        }
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
            | extra;

        let l4 = self.table_of(self.l4_frame)?;
        let l3_frame = self.ensure_table(&mut l4[virt.p4_index()])?;
        let l3 = self.table_of(l3_frame)?;
        let l2_frame = self.ensure_table(&mut l3[virt.p3_index()])?;
        let l2 = self.table_of(l2_frame)?;
        let l1_frame = self.ensure_table(&mut l2[virt.p2_index()])?;
        let l1 = self.table_of(l1_frame)?;

        let entry = &mut l1[virt.p1_index()];
        if !entry.is_unused() {
            return Err(MapError::AlreadyMapped);
        }
        entry.set_frame(frame, flags);
        if self.is_active() {
            tlb::flush(virt);
        }
        Ok(())
    }

    /// 撤销一页用户映射，返回被解除的物理帧（未映射或非私有返回 `None`）。
    pub fn unmap_user_page(&self, virt: VirtAddr) -> Option<PhysFrame<Size4KiB>> {
        if !virt.is_aligned(Size4KiB::SIZE) {
            return None;
        }
        let l4 = self.table_of(self.l4_frame).ok()?;
        let l3 = self.private_child(&l4[virt.p4_index()])?;
        let l3 = self.table_of(l3).ok()?;
        let l2 = self.private_child(&l3[virt.p3_index()])?;
        let l2 = self.table_of(l2).ok()?;
        let l1 = self.private_child(&l2[virt.p2_index()])?;
        let l1 = self.table_of(l1).ok()?;
        let entry = &mut l1[virt.p1_index()];
        if !entry.flags().contains(PageTableFlags::PRESENT) {
            return None;
        }
        let frame = PhysFrame::containing_address(entry.addr());
        entry.set_unused();
        if self.is_active() {
            tlb::flush(virt);
        }
        Some(frame)
    }

    /// 只接受**私有**子表：共享表里的映射属于内核，用户态无权改动。
    fn private_child(&self, entry: &PageTableEntry) -> Option<PhysFrame<Size4KiB>> {
        if entry.is_unused() || entry.flags().contains(PageTableFlags::HUGE_PAGE) {
            return None;
        }
        let frame = PhysFrame::containing_address(entry.addr());
        self.private
            .lock_irqsave()
            .contains(&frame)
            .then_some(frame)
    }

    /// 修改一页用户映射的权限（不存在或非私有返回 `false`）。
    pub fn protect_user_page(&self, virt: VirtAddr, writable: bool, executable: bool) -> bool {
        if !virt.is_aligned(Size4KiB::SIZE) {
            return false;
        }
        let Ok(l4) = self.table_of(self.l4_frame) else {
            return false;
        };
        let Some(l3) = self.private_child(&l4[virt.p4_index()]) else {
            return false;
        };
        let Ok(l3) = self.table_of(l3) else {
            return false;
        };
        let Some(l2) = self.private_child(&l3[virt.p3_index()]) else {
            return false;
        };
        let Ok(l2) = self.table_of(l2) else {
            return false;
        };
        let Some(l1) = self.private_child(&l2[virt.p2_index()]) else {
            return false;
        };
        let Ok(l1) = self.table_of(l1) else {
            return false;
        };
        let entry = &mut l1[virt.p1_index()];
        if !entry.flags().contains(PageTableFlags::PRESENT) {
            return false;
        }
        let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        if writable {
            flags |= PageTableFlags::WRITABLE;
        }
        if !executable {
            flags |= PageTableFlags::NO_EXECUTE;
        }
        entry.set_flags(flags);
        if self.is_active() {
            tlb::flush(virt);
        }
        true
    }
}
