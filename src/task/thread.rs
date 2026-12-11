//! 内核线程对象：独立内核栈 + 保存的 CPU 上下文。
use alloc::boxed::Box;
use alloc::vec::Vec;
use x86_64::VirtAddr;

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

/// 内核线程。
///
/// `context` 用 `Box` 包装：线程在调度器各队列间移动时，堆上
/// `Context` 的地址保持稳定，供上下文切换的裸指针安全使用。
#[derive(Debug)]
pub struct Thread {
    pub id: ThreadId,
    pub name: &'static str,
    pub state: ThreadState,
    /// 线程入口函数。
    pub entry: fn(),
    /// 保存的 CPU 上下文（switch_context 的保存/恢复目标）。
    pub context: Box<Context>,
    /// 内核栈顶（16 字节对齐），ring3 陷入时作为 TSS.RSP0。
    stack_top: u64,
    /// 独立内核栈（持有所有权，线程退出后由调度器回收）。
    stack: Vec<u8>,
}

/// 新线程的启动跳板：调度器首次切换到该线程时，`ret` 落在这里。
///
/// 从调度器查询当前线程的入口并调用；入口返回即线程结束。
extern "C" fn thread_trampoline() -> ! {
    let entry = crate::task::scheduler::current_entry();
    entry();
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
            stack_top: top_aligned,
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
