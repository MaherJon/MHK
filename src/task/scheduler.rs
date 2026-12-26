//! 轮转调度器：基于真实上下文切换的抢占式调度。
//!
//! 设计要点：
//! - 每个线程拥有独立内核栈与 `Box<Context>`（堆地址稳定）；
//! - 调度器临界区在**线程上下文**里一律「先关中断再取锁」：从根上消除
//!   「持锁被中断 -> 中断处理器再取锁」的单核死锁；中断上下文（IF 已关）
//!   调用时等价普通加锁；
//! - 上下文切换发生在锁外，但**从释放锁到切换完成全程关中断**：这段时间
//!   `running` 已指向下一个线程而 CPU 还站在当前栈上，若被抢占，抢占路径
//!   会把当前栈的现场存进别人的 `Context`，两个线程共用一套栈；
//! - 时钟节拍置 `NEED_RESCHED`；真正的切换发生在 [`preempt`]（时钟/
//!   键盘中断收尾处，先发 EOI 再切换）与 [`check_resched`]（idle 等
//!   安全点）两处，抢占因此不依赖线程主动让出；
//! - `Context` 随栈保存 RFLAGS：中断内被切换走的线程以 IF=0 恢复并
//!   由 `iretq` 交还原执行流，普通让出的线程以 IF=1 恢复，不会把
//!   关中断状态“漏”给下一个线程；
//! - `wake()` 先于 `block_current()` 到达时记账到 `pending_wakes`，
//!   避免「唤醒丢失」挂死；
//! - 定时等待由 `sleepers` 睡眠队列实现：线程在 `block_current` 之前
//!   登记截止节拍，时钟中断在 `tick` 里把到期的线程搬回就绪队列。
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use x86_64::instructions::interrupts;
use x86_64::structures::paging::{PhysFrame, Size4KiB};

use crate::arch::x86_64::context::{self, Context};
use crate::memory::paging;
use crate::sync::spinlock::SpinLock;
use crate::task::thread::{Entry, Thread, ThreadId, ThreadState, UserEntry};

/// 时间片：节拍数达到该值时提示重新调度（PIT 默认 ~18.2Hz）。
const TIMESLICE: u64 = 5;

/// 自启动以来的时钟节拍数（由定时器中断递增，无锁）。
static TICKS: AtomicU64 = AtomicU64::new(0);
/// 安全点消费的重调度请求。
static NEED_RESCHED: AtomicBool = AtomicBool::new(false);

/// 睡眠登记：`id` 线程在 `deadline` 节拍到期时被时钟唤醒。
#[derive(Debug, Clone, Copy)]
struct Sleeper {
    id: ThreadId,
    deadline: u64,
}

struct Scheduler {
    ready: VecDeque<Thread>,
    running: Option<Thread>,
    /// 阻塞等待事件的线程（由 `wake` 唤醒）。
    blocked: Vec<Thread>,
    /// 已退出、待回收的线程。栈的释放在锁外、且只在开中断的
    /// 线程上下文进行（见 [`reclaim_dead`]）。
    graveyard: Vec<Thread>,
    /// 唤醒先于阻塞到达的记账（防「唤醒丢失」）。
    pending_wakes: Vec<ThreadId>,
    /// 定时等待登记（按截止节拍唤醒，见 [`sleep_until`]）。
    sleepers: Vec<Sleeper>,
    next_id: u64,
    /// 已完成的上下文切换次数。
    switches: u64,
}

impl Scheduler {
    const fn new() -> Self {
        Scheduler {
            ready: VecDeque::new(),
            running: None,
            blocked: Vec::new(),
            graveyard: Vec::new(),
            pending_wakes: Vec::new(),
            sleepers: Vec::new(),
            next_id: 1,
            switches: 0,
        }
    }
}

static SCHEDULER: SpinLock<Scheduler> = SpinLock::new(Scheduler::new());

/// 内核主循环（bootstrap）被切换出去时的保存位置。
/// `running == None` 表示 CPU 当前逻辑上处于 bootstrap。
static mut BOOTSTRAP_CONTEXT: Context = Context { rsp: 0 };
/// 退出线程不保存现场，切换时写入该占位上下文。
static mut SCRATCH_CONTEXT: Context = Context { rsp: 0 };

/// 派生一个新内核线程并加入就绪队列。
pub fn spawn(name: &'static str, entry: fn()) -> ThreadId {
    let id = next_thread_id();
    // 栈分配（可能触发堆扩容）放在锁外
    let thread = Thread::new_kernel(id, name, entry);
    SCHEDULER.lock_irqsave().ready.push_back(thread);
    log::info!("thread spawned: {name} (id {}, stack {} KiB)", id.0, 16);
    id
}

/// 派生一个用户线程：首次被调度时降权到 ring3。
///
/// `address_space` 是所属进程的 L4 帧——调度器在切入它之前会把 CR3
/// 换过去，因此用户程序只能看见自己进程的映射。
pub fn spawn_user(
    name: &'static str,
    user: UserEntry,
    address_space: PhysFrame<Size4KiB>,
) -> ThreadId {
    let id = next_thread_id();
    let thread = Thread::new_user(id, name, user, address_space);
    SCHEDULER.lock_irqsave().ready.push_back(thread);
    log::info!(
        "user thread spawned: {name} (id {}, l4 {:#x})",
        id.0,
        address_space.start_address().as_u64()
    );
    id
}

/// 分配下一个线程标识（只加不减，单调唯一）。
fn next_thread_id() -> ThreadId {
    let mut s = SCHEDULER.lock_irqsave();
    let id = ThreadId(s.next_id);
    s.next_id += 1;
    id
}

/// 时钟节拍回调（定时器中断上下文调用）。
///
/// 这里会取调度器锁：安全的前提是调度器**所有**临界区都用
/// `lock_irqsave`——持锁期间中断已屏蔽，时钟中断无法打断持锁者，
/// 因此单核下不存在「中断等在自旋锁上」的死锁。
pub fn tick() {
    let t = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    if t.is_multiple_of(TIMESLICE) {
        NEED_RESCHED.store(true, Ordering::Release);
    }
    // 到期的定时等待者需要立刻回到就绪队列（否则要等到下一个时间片）
    if expire_sleepers(t) > 0 {
        NEED_RESCHED.store(true, Ordering::Release);
    }
}

/// 把到期的睡眠者搬回就绪队列，返回到期数量。
///
/// 运行在时钟中断内：只做队列搬运，不释放内存；唯一可能的分配是
/// `ready.push_back` 扩容（与键盘中断路径的 `wake` 同级风险）。
fn expire_sleepers(now: u64) -> usize {
    let mut s = SCHEDULER.lock_irqsave();
    let mut expired = 0;
    let mut i = 0;
    while i < s.sleepers.len() {
        if s.sleepers[i].deadline > now {
            i += 1;
            continue;
        }
        let id = s.sleepers.swap_remove(i).id;
        if let Some(pos) = s.blocked.iter().position(|t| t.id == id) {
            let mut t = s.blocked.remove(pos);
            t.state = ThreadState::Ready;
            s.ready.push_back(t);
            expired += 1;
        } else if !s.pending_wakes.contains(&id) {
            // 到期早于真正挂起（登记与 block_current 之间）：记账，避免丢唤醒
            s.pending_wakes.push(id);
            expired += 1;
        }
    }
    expired
}

/// 为当前线程登记「最多睡到 `deadline` 节拍」。
///
/// 只登记、不切换：定时等待通常还有别的唤醒源（如通道等待队列），
/// 调用方把两者都登记好再 [`block_current`]，任一先到都由
/// `pending_wakes` 记账，因此不会丢唤醒。
pub fn sleep_until(deadline: u64) {
    let mut s = SCHEDULER.lock_irqsave();
    if let Some(current) = s.running.as_ref() {
        let me = current.id;
        // 同一线程只保留一条登记（重复调用以最新截止时间为准）
        s.sleepers.retain(|x| x.id != me);
        s.sleepers.push(Sleeper { id: me, deadline });
    }
}

/// 撤销当前线程的睡眠登记（提前拿到事件时调用，重复调用无副作用）。
pub fn cancel_sleep() {
    let mut s = SCHEDULER.lock_irqsave();
    let me = s.running.as_ref().map(|t| t.id);
    if let Some(me) = me {
        s.sleepers.retain(|x| x.id != me);
    }
}

/// 主循环等安全点调用的重调度入口：消费 `NEED_RESCHED`。
pub fn check_resched() {
    if NEED_RESCHED.swap(false, Ordering::AcqRel) {
        schedule();
    }
}

/// 中断上下文抢占入口（时钟/键盘中断已发 EOI 后调用）。
///
/// 与 [`check_resched`] 行为一致，但语义上明确「发生在中断处理器
/// 栈帧上」：被切换走的线程保存的返回点是 `schedule()` 内的
/// `switch_context` 之后，恢复后沿中断处理器返回路径 `iretq` 回到
/// 被中断的执行流。
pub fn preempt() {
    check_resched();
}

/// 协作式让出：当前执行流回就绪队列，切换到下一个就绪线程。
pub fn yield_now() {
    schedule();
}

/// 回收已退出线程的栈与上下文。
///
/// 只在**开中断的线程上下文**（含 bootstrap）调用：释放 `Vec<u8>` 会取
/// 堆锁，若在关中断的中断上下文执行，而堆锁恰被某个已被抢占的线程持有，
/// 单核会永久自旋。中断上下文直接跳过，留给下一个安全点。
///
/// 安全性还依赖 [`thread_exit`] 在「登记退出 -> 切换完成」期间保持关中断：
/// 否则别的上下文会在 CPU 仍站在退出线程栈上时把它释放掉。
pub fn reclaim_dead() {
    if !interrupts::are_enabled() {
        return;
    }
    let garbage: Vec<Thread> = {
        let mut s = SCHEDULER.lock_irqsave();
        core::mem::take(&mut s.graveyard)
    };
    if !garbage.is_empty() {
        log::debug!("reclaimed {} exited thread(s)", garbage.len());
        drop(garbage); // 锁外、开中断状态：堆锁竞争可被调度化解
    }
}

/// 为即将恢复的执行流准备现场：切 CR3、写 TSS.RSP0、取出上下文指针。
///
/// `None` 表示切回内核主循环（bootstrap）：恢复启动地址空间，且不改写
/// RSP0（bootstrap 不运行 ring3，不需要专门的陷入栈）。
fn prepare(next: Option<&Thread>) -> *const Context {
    match next {
        Some(t) => {
            // 先换地址空间再换栈：新地址空间同样映射了内核堆（内核栈所在）
            paging::activate_address_space(t.address_space);
            crate::arch::x86_64::gdt::set_privilege_stack(t.stack_top());
            // `syscall` 指令不切栈：入口桩从这里读本线程的内核栈顶
            crate::linux::set_kernel_stack(t.stack_top().as_u64());
            // FS 是 CPU 级寄存器：切回线程时把它的 TLS 基址写回去
            crate::linux::write_fs_base(t.fs_base);
            &*t.context as *const Context
        }
        None => {
            paging::activate_address_space(None);
            crate::linux::write_fs_base(0);
            &raw const BOOTSTRAP_CONTEXT
        }
    }
}

/// 更新当前线程的 FS 基址（Linux `arch_prctl(ARCH_SET_FS)` 的落地实现）。
///
/// 同时记账到线程对象：线程被抢占后 MSR 会被别的线程改写，恢复现场时
/// [`prepare`] 必须能把它写回来。
pub fn set_current_fs_base(base: u64) {
    {
        let mut s = SCHEDULER.lock_irqsave();
        if let Some(t) = s.running.as_mut() {
            t.fs_base = base;
        }
    }
    crate::linux::write_fs_base(base);
}

/// 调度核心：选下一个就绪线程并执行上下文切换。
///
/// `running == None` 表示调用方是内核主循环（bootstrap），
/// 其现场保存在 [`BOOTSTRAP_CONTEXT`]。
///
/// **中断必须在「释放调度器锁」到「完成切换」之间保持关闭**：这段时间里
/// `s.running` 已经指向下一个线程，但 CPU 还站在当前线程的栈上。若此时
/// 被时钟中断抢占，抢占路径会把 `running` 再取一次、把当前栈的现场存进
/// 别人的 `Context`——于是两个线程共用一套栈，返回地址指向堆里的任意
/// 数据（表现为 `rip`/`rsp` 落在堆区间）。因此这里手工管理 IF：锁用不带
/// `_irqsave` 的 `lock()`（IF 已由本函数关闭），切换返回后再按进入时的
/// 状态恢复。
pub fn schedule() {
    // 先回收已退出线程（此刻必然站在别的栈上）；中断上下文自动跳过
    reclaim_dead();

    let irq_was_enabled = interrupts::are_enabled();
    if irq_was_enabled {
        interrupts::disable();
    }

    let old_ctx: *mut Context;
    let new_ctx: *const Context;
    {
        let mut s = SCHEDULER.lock();

        if s.ready.is_empty() {
            // 无可运行线程：继续当前执行流（bootstrap 空转或线程直行）
            drop(s);
            if irq_was_enabled {
                interrupts::enable();
            }
            return;
        }

        let mut next = s.ready.pop_front().expect("ready queue not empty");
        old_ctx = match s.running.take() {
            Some(mut current) => {
                current.state = ThreadState::Ready;
                let ctx = &mut *current.context as *mut Context;
                s.ready.push_back(current);
                ctx
            }
            None => &raw mut BOOTSTRAP_CONTEXT,
        };
        let nctx = prepare(Some(&next));
        next.state = ThreadState::Running;
        s.running = Some(next);
        s.switches += 1;
        new_ctx = nctx;
    } // 锁已释放；IF 仍为 0，不存在「已记账但未切换」的可抢占窗口

    NEED_RESCHED.store(false, Ordering::Relaxed);
    // SAFETY: 两个上下文均有效且堆地址稳定；锁已在作用域末释放
    unsafe { context::switch(old_ctx, new_ctx) };
    // 恢复点：RFLAGS 来自切出时保存的值（本函数已关中断，故为 IF=0），
    // 按进入本函数时的状态还原，避免把「关中断」漏给调用者
    if irq_was_enabled {
        interrupts::enable();
    }
}

/// 挂起当前线程等待事件（由 [`wake`] 唤醒后从切换点恢复）。
pub fn block_current() {
    let irq_was_enabled = interrupts::are_enabled();
    if irq_was_enabled {
        interrupts::disable();
    }

    let old_ctx: *mut Context;
    let new_ctx: *const Context;
    {
        let mut s = SCHEDULER.lock();

        // 唤醒先于阻塞到达：直接消费记账，不真正挂起
        let current_id = s.running.as_ref().expect("block_current outside thread").id;
        if let Some(pos) = s.pending_wakes.iter().position(|&i| i == current_id) {
            s.pending_wakes.remove(pos);
            drop(s);
            if irq_was_enabled {
                interrupts::enable();
            }
            return;
        }

        let mut current = s.running.take().expect("block_current outside thread");
        current.state = ThreadState::Blocked;
        old_ctx = &mut *current.context as *mut Context;
        s.blocked.push(current);

        if let Some(mut next) = s.ready.pop_front() {
            let nctx = prepare(Some(&next));
            next.state = ThreadState::Running;
            s.running = Some(next);
            new_ctx = nctx;
        } else {
            // 无就绪线程：切回内核主循环（bootstrap 空转），并恢复内核地址空间
            s.running = None;
            new_ctx = prepare(None);
        }
        s.switches += 1;
    }
    // SAFETY: 同 schedule()；被唤醒后从本函数的调用点继续
    unsafe { context::switch(old_ctx, new_ctx) };
    if irq_was_enabled {
        interrupts::enable();
    }
}

/// 唤醒一个阻塞线程（线程上下文与中断上下文均可安全调用）。
pub fn wake(id: ThreadId) {
    {
        let mut s = SCHEDULER.lock_irqsave();
        if let Some(pos) = s.blocked.iter().position(|t| t.id == id) {
            let mut t = s.blocked.remove(pos);
            t.state = ThreadState::Ready;
            s.ready.push_back(t);
        } else if !s.pending_wakes.contains(&id) {
            // 目标尚未挂起：记账，待其 block_current 时消费
            s.pending_wakes.push(id);
        }
    }
    NEED_RESCHED.store(true, Ordering::Release);
}

/// 结束当前线程：现场不再保存，栈与上下文由后续 [`reclaim_dead`] 回收。
///
/// 从「登记进回收队列」到「切换完成」必须保持关中断：中途若被时钟中断
/// 抢占，另一个上下文可能在 CPU 仍站在本线程栈上时把它释放掉。
pub fn thread_exit() -> ! {
    if interrupts::are_enabled() {
        interrupts::disable();
    }

    let new_ctx: *const Context;
    {
        // 中断已关，普通 lock 即可（避免嵌套的 IF 保存/恢复）
        let mut s = SCHEDULER.lock();

        let mut current = s
            .running
            .take()
            .expect("thread_exit called outside thread context");
        current.state = ThreadState::Terminated;
        s.graveyard.push(current);

        if let Some(mut next) = s.ready.pop_front() {
            let nctx = prepare(Some(&next));
            next.state = ThreadState::Running;
            s.running = Some(next);
            new_ctx = nctx;
        } else {
            // 无就绪线程：切回 bootstrap；回收队列留待其下次调度
            s.running = None;
            new_ctx = prepare(None);
        }
        s.switches += 1;
    }
    // SAFETY: 不保存现场（SCRATCH 占位）。切换后 CPU 已离开本线程的栈，
    // 回收队列里的它才可被安全释放
    unsafe { context::switch(&raw mut SCRATCH_CONTEXT, new_ctx) };
    // 切换后执行流已落在被恢复线程的栈上，永远到不了这里
    unreachable!("thread_exit: must not return to a dying thread")
}

/// 当前正在执行的线程入口（trampoline 首次运行时查询）。
pub fn current_entry() -> Entry {
    let s = SCHEDULER.lock_irqsave();
    s.running
        .as_ref()
        .expect("current_entry: no running thread")
        .entry
}

/// 当前线程标识；bootstrap（内核主循环）返回 `ThreadId(0)`。
pub fn current_id() -> ThreadId {
    let s = SCHEDULER.lock_irqsave();
    s.running.as_ref().map_or(ThreadId(0), |t| t.id)
}

/// 当前线程所属地址空间的 L4 帧；bootstrap 与内核线程返回 `None`。
///
/// 进程子系统据此反查「当前运行的是哪个用户进程」。
pub fn current_address_space() -> Option<PhysFrame<Size4KiB>> {
    SCHEDULER
        .lock_irqsave()
        .running
        .as_ref()
        .and_then(|t| t.address_space)
}

/// 就绪线程数（统计用）。
pub fn ready_count() -> usize {
    SCHEDULER.lock_irqsave().ready.len()
}

/// 累计上下文切换次数（统计用）。
pub fn switch_count() -> u64 {
    SCHEDULER.lock_irqsave().switches
}

/// 累计时钟节拍数。
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}
