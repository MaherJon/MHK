//! 内核线程对象：独立内核栈 + 保存的 CPU 上下文。
use alloc::boxed::Box;
use alloc::vec::Vec;
use x86_64::VirtAddr;
use x86_64::structures::paging::{PhysFrame, Size4KiB};

use crate::arch::x86_64::context::Context;

/// 内核栈大小（不含对齐余量）。
const STACK_SIZE: usize = 16 * 1024;

/// 线程标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ThreadId(pub u64);

/// 线程生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    /// 在就绪队列中等待调度。
    Ready,
    /// 正在 CPU 上执行。
    Running,
    /// 等待事件（如 IPC 消息到达）。
    Blocked,
    /// 已结束（栈与上下文待调度器回收）。
    Terminated,
}

/// 用户态入口点（由进程加载器决定）。
#[derive(Debug, Clone, Copy)]
pub struct UserEntry {
    /// 用户程序入口虚拟地址（ring3 下执行的第一条指令）。
    pub rip: VirtAddr,
    /// 用户栈顶（栈向下生长，取栈区末尾）。
    pub rsp: VirtAddr,
    /// 是否按 Linux ABI 进入：为真时清零通用寄存器（`execve` 语义），
    /// 并允许该线程使用 `syscall` 指令（LSTAR 入口）。
    pub linux_abi: bool,
}

/// 线程入口：决定首次被调度时是留在 ring0 还是降权到 ring3。
#[derive(Debug, Clone, Copy)]
pub enum Entry {
    /// 内核线程：直接在 ring0 调用函数。
    Kernel(fn()),
    /// 用户线程：经 `iretq` 进入用户态，靠系统调用回到内核。
    User(UserEntry),
}

/// 内核线程。
///
/// `context` 用 `Box` 包装：线程在调度器各队列间移动时，堆上
/// `Context` 的地址保持稳定，供上下文切换的裸指针安全使用。
#[derive(Debug)]
pub struct Thread {
    pub id: ThreadId,
    pub name: &'static str,
    pub state: ThreadState,
    /// 线程入口（内核函数或用户态入口点）。
    pub entry: Entry,
    /// 保存的 CPU 上下文（switch_context 的保存/恢复目标）。
    pub context: Box<Context>,
    /// 该线程所属地址空间的 L4 帧；`None` 表示内核启动地址空间。
    ///
    /// 调度器切换前据此写 CR3：用户线程运行在自己的进程地址空间里，
    /// 内核线程（含 bootstrap）留在启动地址空间。
    pub address_space: Option<PhysFrame<Size4KiB>>,
    /// 内核栈顶（16 字节对齐），ring3 陷入时作为 TSS.RSP0。
    stack_top: u64,
    /// 用户线程的 `FS` 基址（x86_64 的 TLS 指针，Linux `arch_prctl` 设置）。
    ///
    /// 保存在线程对象上而不是只写 MSR：线程被抢占后 MSR 会被下一个线程改写，
    /// 调度器切回本线程时必须把它的基址写回去，否则用户态 TLS 全部错位。
    pub fs_base: u64,
    /// 独立内核栈（持有所有权，线程退出后由调度器回收）。
    stack: Vec<u8>,
}

/// 新线程的启动跳板：调度器首次切换到该线程时，`ret` 落在这里。
///
/// 按线程入口分派：内核线程直接调用函数（返回即线程结束）；用户线程
/// 降权到 ring3——系统调用触发的中断帧会落在本线程的内核栈上（RSP0），
/// 所以内核栈对用户线程同样是必需的。
extern "C" fn thread_trampoline() -> ! {
    match crate::task::scheduler::current_entry() {
        Entry::Kernel(entry) => entry(),
        Entry::User(user) => {
            log::info!(
                "[thread] dropping to ring3: rip={:#x}, rsp={:#x}, {}",
                user.rip.as_u64(),
                user.rsp.as_u64(),
                if user.linux_abi {
                    "linux-abi"
                } else {
                    "mhk-abi"
                }
            );
            // SAFETY: 进程加载器已把用户页映射进本线程的地址空间，
            // 且 prepare() 已按本线程内核栈写好 TSS.RSP0
            unsafe {
                if user.linux_abi {
                    crate::arch::x86_64::usermode::enter_user_mode_zeroed(user.rip, user.rsp)
                } else {
                    crate::arch::x86_64::usermode::enter_user_mode(user.rip, user.rsp)
                }
            };
        }
    }
    crate::task::scheduler::thread_exit();
}

impl Thread {
    /// 创建带有独立内核栈的线程；栈上预置 trampoline 返回帧。
    ///
    /// 初始栈布局（总长 `STACK_SIZE + 16`，顶部 16 字节为对齐余量）：
    /// ```text
    /// base                 stack 底（Vec 起始地址）
    /// ...
    /// T-56 .. T-8          6 个清零槽位（r15,r14,r13,r12,rbx,rbp）
    /// T-8  .. T            RFLAGS（0x202：保留位 + IF，线程以开中断启动）
    /// T    .. T+8          trampoline 地址（ret 的跳转目标）
    /// T = align_down(base + STACK_SIZE, 16)   16 字节对齐
    /// ```
    /// 初始 `context.rsp = T - 56`：switch_context 恢复后先 pop 六个
    /// 寄存器、`popfq` 恢复标志，再 `ret` 到 trampoline，此时
    /// rsp = T+8 ≡ 8 (mod 16)，满足函数入口的栈对齐约定。
    pub fn new_kernel(id: ThreadId, name: &'static str, entry: fn()) -> Self {
        Self::with_stack(id, name, Entry::Kernel(entry), None)
    }

    /// 创建用户线程：内核栈照旧分配（ring3 陷入时作 RSP0），
    /// 首次调度时由 trampoline 降权到 `user.rip`。
    pub fn new_user(
        id: ThreadId,
        name: &'static str,
        user: UserEntry,
        address_space: PhysFrame<Size4KiB>,
    ) -> Self {
        Self::with_stack(id, name, Entry::User(user), Some(address_space))
    }

    /// 分配内核栈并预置 trampoline 返回帧（两种线程共用）。
    fn with_stack(
        id: ThreadId,
        name: &'static str,
        entry: Entry,
        address_space: Option<PhysFrame<Size4KiB>>,
    ) -> Self {
        // 堆余量不足时先扩容，避免栈分配触发 alloc error panic
        if crate::memory::heap::free() < STACK_SIZE + 1024 {
            crate::memory::heap::grow(STACK_SIZE);
        }
        let stack = alloc::vec![0u8; STACK_SIZE + 16];

        let base = stack.as_ptr() as u64;
        // 注意：必须以 base+STACK_SIZE（而非 +总长）对齐——否则当 base+总长
        // 恰好 16 对齐时，T 会落在 Vec 末尾之外，写 [T] 即堆越界。
        // 顶部多分配的 16 字节余量保证 [T-8, T+8) 恒在分配区间内。
        let top_aligned = (base + STACK_SIZE as u64) & !0xF;

        let trampoline: extern "C" fn() -> ! = thread_trampoline;
        // SAFETY: [top_aligned-8, top_aligned+8) 严格位于栈分配区间内
        //（top_aligned <= base + STACK_SIZE <= base + 总长 - 16），
        // 且此内存尚未投入执行
        unsafe {
            core::ptr::write((top_aligned - 8) as *mut u64, 0x202);
            core::ptr::write(top_aligned as *mut u64, trampoline as usize as u64);
        }

        Thread {
            id,
            name,
            state: ThreadState::Ready,
            entry,
            context: Box::new(Context {
                rsp: top_aligned - 56,
            }),
            address_space,
            stack_top: top_aligned,
            fs_base: 0,
            stack,
        }
    }

    /// 内核栈顶（16 字节对齐）。
    pub fn stack_top(&self) -> VirtAddr {
        VirtAddr::new(self.stack_top)
    }

    /// 内核栈大小（诊断用）。
    pub fn stack_size(&self) -> usize {
        self.stack.len()
    }
}
