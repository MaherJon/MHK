//! 进程子系统：隔离单元 = 一套独立的用户地址空间。
//!
//! 微内核里「进程」只负责隔离：它拥有一套自己的用户页表，内核资源
//! （通道、控制台）通过系统调用与消息传递访问，不随进程私有。
//! 线程通过 [`crate::task::scheduler::spawn_user`] 挂到进程上运行，
//! 调度器据此在切换前改写 CR3，于是用户程序只能看见自己的映射。
use alloc::boxed::Box;
use alloc::vec::Vec;
use x86_64::VirtAddr;
use x86_64::structures::paging::{PageSize, PageTableFlags, PhysFrame, Size4KiB};

use crate::memory::frame_allocator::alloc_frame;
use crate::memory::paging::{self, AddressSpace};
use crate::sync::spinlock::SpinLock;
use crate::task::scheduler;
use crate::task::thread::{ThreadId, UserEntry};

pub mod elf;
pub mod ramdisk;

/// 用户程序装载基址（ELF 的 PT_LOAD 段从该地址向上排布）。
pub const USER_PROGRAM_BASE: u64 = paging::USER_SPACE_BASE;
/// 用户栈顶：用户区间末端一页的末尾（栈向下生长）。
pub const USER_STACK_TOP: u64 = paging::USER_SPACE_END - Size4KiB::SIZE;
/// 默认用户栈大小：4 页（16 KiB）。
pub const DEFAULT_STACK_PAGES: u64 = 4;

/// 进程标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProcessId(pub u64);

/// 进程对象。
pub struct Process {
    pub id: ProcessId,
    pub name: &'static str,
    address_space: AddressSpace,
}

impl Process {
    /// 进程的地址空间（映射用户页的入口）。
    pub fn address_space(&self) -> &AddressSpace {
        &self.address_space
    }

    /// 进程地址空间的 L4 物理帧（交给调度器切 CR3）。
    pub fn l4_frame(&self) -> PhysFrame<Size4KiB> {
        self.address_space.l4_frame()
    }
}

/// 进程注册表。
///
/// `Process` 用 `Box::leak` 静态化：线程会长期持有它的 L4 帧，注册表
/// 也需要按 pid 反查，生命周期必须与内核一致（本阶段没有进程回收）。
struct Registry {
    processes: Vec<&'static Process>,
    next_id: u64,
}

static REGISTRY: SpinLock<Registry> = SpinLock::new(Registry {
    processes: Vec::new(),
    next_id: 1,
});

/// 创建一个拥有独立地址空间的进程。
///
/// 地址空间构造要分配页表帧，放在注册表锁外进行：堆/帧分配器与注册表
/// 之间不产生嵌套加锁顺序。
pub fn create(name: &'static str) -> &'static Process {
    let address_space = AddressSpace::new().expect("process: out of frames for address space");
    let id = {
        let mut r = REGISTRY.lock_irqsave();
        let id = ProcessId(r.next_id);
        r.next_id += 1;
        id
    };
    let process: &'static Process = Box::leak(Box::new(Process {
        id,
        name,
        address_space,
    }));
    REGISTRY.lock_irqsave().processes.push(process);
    log::info!(
        "process created: {} (pid {}, l4 {:#x})",
        name,
        id.0,
        process.l4_frame().start_address().as_u64()
    );
    process
}

/// 按 pid 查找进程。
pub fn get(id: ProcessId) -> Option<&'static Process> {
    REGISTRY
        .lock_irqsave()
        .processes
        .iter()
        .find(|p| p.id == id)
        .copied()
}

/// 进程数量（诊断用）。
pub fn count() -> usize {
    REGISTRY.lock_irqsave().processes.len()
}

/// 进程快照 `(pid, 名字)`，供 `ps` 系统调用与诊断使用。
pub fn snapshot() -> Vec<(u64, &'static str)> {
    REGISTRY
        .lock_irqsave()
        .processes
        .iter()
        .map(|p| (p.id.0, p.name))
        .collect()
}

/// 当前线程所属的进程；bootstrap 与内核线程返回 `None`。
///
/// 判定依据是线程地址空间的 L4 帧：用户线程的 L4 必属于某个进程，
/// 内核线程则没有独立地址空间。
pub fn current() -> Option<&'static Process> {
    let l4 = scheduler::current_address_space()?;
    REGISTRY
        .lock_irqsave()
        .processes
        .iter()
        .copied()
        .find(|p| p.l4_frame() == l4)
}

/// 按 ramdisk 名字启动程序；名字不存在返回 `None`。
///
/// 这是用户态 `spawn` 系统调用的落地实现：名字到镜像的映射留在内核，
/// 用户程序只传名字，拿不到任意字节流去「加载」。
pub fn spawn_by_name(name: &str) -> Option<(&'static Process, ThreadId)> {
    let (name, image) = ramdisk::lookup(name)?;
    Some(spawn(name, image))
}

/// 从 ELF 镜像创建进程、映射用户栈并派发用户线程。
///
/// 这是「启动一个用户程序」的唯一入口：把栈的布局约定（顶端、
/// 页数、不可执行）收在这里，调用方只需给出名字与镜像字节。
/// 返回进程对象与其用户线程 id（后者供中断唤醒等场景使用）。
pub fn spawn(name: &'static str, elf_image: &[u8]) -> (&'static Process, ThreadId) {
    let process = create(name);
    let image = elf::load(process, elf_image).expect("process: failed to load ELF image");

    // 用户栈：栈顶之下连续 DEFAULT_STACK_PAGES 页，全部不可执行
    for i in 0..DEFAULT_STACK_PAGES {
        let frame = alloc_frame().expect("process: out of frames for user stack");
        let top = USER_STACK_TOP - i * Size4KiB::SIZE;
        process
            .address_space()
            .map_user_page(
                VirtAddr::new(top - Size4KiB::SIZE),
                frame,
                PageTableFlags::NO_EXECUTE,
            )
            .expect("process: map user stack page");
    }

    let tid = scheduler::spawn_user(
        name,
        UserEntry {
            rip: image.entry,
            // 减 8：让函数入口的栈对齐看起来像「刚被 call 压过返回地址」
            rsp: VirtAddr::new(USER_STACK_TOP - 8),
        },
        process.l4_frame(),
    );
    (process, tid)
}

/// 初始化进程子系统。
pub fn init() {
    log::info!("process subsystem ready (per-process address spaces)");
}
