//! Linux ABI 兼容层：让**真实 glibc 静态程序**在本内核上跑起来。
//!
//! 设计取舍：
//! - 两条系统调用入口并存，互不干扰：`int 0x80` 保持 MHK 自有 ABI
//!   （见 [`crate::syscall`]），`syscall` 指令走 Linux 编号 + 负 errno；
//!   musl/glibc 在 x86_64 上生成的是 `syscall`，`int 0x80` 只出现在
//!   32 位兼容路径，因此不需要「每进程 ABI 标志」。
//! - 兼容层是**薄**的：它不模拟 Linux 的内核对象，只提供启动一个静态
//!   C 程序所需的最小面（fd 0/1/2、匿名内存、`brk`、TLS 基址、时间与
//!   身份信息），并把 `open/read/fstat/getdents64` 原样接到
//!   [`crate::vfs`] 的只读 ramfs 与进程 fd 表上。进程隔离仍由本内核的
//!   地址空间负责。
//! - 低地址用户映射：32 位小代码模型的静态程序必须链接在 4 GiB 以下，
//!   因此本层允许低地址装载；页表隔离由
//!   [`crate::memory::paging::AddressSpace::map_user_page`] 的写时克隆保证。
//!
//! 未实现（返回 `-ENOSYS` 并在串口告警）：真正的信号投递、进程创建、
//! 可写文件系统与 `execve`。静态 hello 世界程序与只读文件访问不会触碰它们。
pub mod entry;
pub mod stack;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use x86_64::VirtAddr;
use x86_64::registers::model_specific::Msr;
use x86_64::structures::paging::PageTableFlags;

use crate::arch::x86_64::gdt;
use crate::arch::x86_64::interrupts;
use crate::memory::frame_allocator::{alloc_frame, dealloc_frame};
use crate::memory::paging::{self, AddressSpace};
use crate::process;
use crate::process::USER_STACK_TOP;
use crate::sync::spinlock::SpinLock;
use crate::task::scheduler;
use crate::utils::console;
use crate::vfs;

// ---------------------------------------------------------------------------
// errno（Linux 编号，返回值为 `-errno` 的补码）
// ---------------------------------------------------------------------------

const ENOENT: i64 = 2;
const EBADF: i64 = 9;
const ENOMEM: i64 = 12;
const EFAULT: i64 = 14;
const ENODEV: i64 = 19;
const ENOTDIR: i64 = 20;
const EISDIR: i64 = 21;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;
const ENOTTY: i64 = 25;
const EROFS: i64 = 30;
const ERANGE: i64 = 34;
const ENAMETOOLONG: i64 = 36;
const ENOSYS: i64 = 38;

/// `-errno` 的 u64 补码形式。
const fn err(e: i64) -> u64 {
    (-e) as u64
}

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 单次读写允许的最大字节数（挡住用户态用超长拷贝压住内核）。
const MAX_IO: u64 = 1024 * 1024;
/// `SFMASK`：进入内核时清掉 IF/TF/DF/AC/NT，避免用户态用标志位干扰内核。
const SFMASK: u64 = 0x47700;
/// 一次时钟节拍的纳秒数（PIT 未重编程，默认 ~18.2 Hz）。
const TICK_NS: u64 = 55_000_000;
/// `mmap` 分配区与用户栈之间预留的距离。
const MMAP_TOP_GAP: u64 = 64 * 1024 * 1024;

/// `mmap` 保护位。
const PROT_WRITE: u64 = 2;
const PROT_EXEC: u64 = 4;
/// `mmap` 标志位。
const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;

/// 每个 Linux 进程的兼容层状态（`brk` 与匿名映射游标）。
struct ProcState {
    pid: u64,
    /// `brk` 的起点（镜像末尾按页对齐）。
    brk_start: u64,
    /// 当前 break（用户可见的返回值）。
    brk_cur: u64,
    /// 已经映射到的页边界（≥ brk_cur）。
    brk_end: u64,
    /// 下一个匿名 `mmap` 地址（向下远离栈，向上增长）。
    mmap_next: u64,
}

static STATES: SpinLock<Vec<ProcState>> = SpinLock::new(Vec::new());

/// 初始化 Linux ABI：打开 `syscall` 扩展、写 STAR/LSTAR/SFMASK。
pub fn init() {
    // SAFETY: 这些 MSR 在内核态写入，值均为合法的入口/掩码
    unsafe {
        let efer = Msr::new(0xC000_0080).read();
        // SCE=1：允许 ring3 执行 syscall/sysret
        Msr::new(0xC000_0080).write(efer | 1);
        // STAR[47:32]：syscall 进入时的内核 CS（SS = CS + 8）
        Msr::new(0xC000_0081).write(0x08u64 << 32);
        // LSTAR：syscall 的入口地址
        Msr::new(0xC000_0082).write(entry::entry_addr());
        // SFMASK：进入内核后关中断
        Msr::new(0xC000_0084).write(SFMASK);
    }
    let (cs, ss) = gdt::user_selectors();
    entry::set_user_selectors(cs.0 as u64 | 3, ss.0 as u64 | 3);
    log::info!(
        "linux ABI ready (syscall entry {:#x}, low user base {:#x}, SFMASK {:#x})",
        entry::entry_addr(),
        paging::USER_SPACE_LOW_BASE,
        SFMASK
    );
}

/// 写 `IA32_FS_BASE`（用户态 TLS 指针）。调度器在恢复线程现场时调用。
pub fn write_fs_base(base: u64) {
    // SAFETY: FS_BASE 是每个逻辑 CPU 私有的 MSR，内核态写入合法
    unsafe { Msr::new(0xC000_0100).write(base) };
}

/// 读 `IA32_FS_BASE`。
pub fn read_fs_base() -> u64 {
    // SAFETY: 只读 MSR
    unsafe { Msr::new(0xC000_0100).read() }
}

/// 登记 `syscall` 入口使用的内核栈顶（调度器切换线程前调用）。
pub fn set_kernel_stack(top: u64) {
    entry::set_kernel_stack(top);
}

/// 为一个刚装载的 Linux 进程建立兼容层状态。
pub fn init_process(pid: u64, image_end: u64) {
    let brk_start = (image_end + 4095) & !4095;
    let state = ProcState {
        pid,
        brk_start,
        brk_cur: brk_start,
        brk_end: brk_start,
        mmap_next: paging::USER_SPACE_END - MMAP_TOP_GAP,
    };
    STATES.lock_irqsave().push(state);
    log::info!("linux process {pid}: brk starts at {brk_start:#x}");
}

fn with_state<R>(pid: u64, f: impl FnOnce(&mut ProcState) -> R) -> Option<R> {
    let mut states = STATES.lock_irqsave();
    states.iter_mut().find(|s| s.pid == pid).map(f)
}

// ---------------------------------------------------------------------------
// 入口：由汇编桩以 C ABI 调用
// ---------------------------------------------------------------------------

/// Linux 系统调用分发（汇编桩在 `sti` 之后调用，可安全睡眠/取锁）。
///
/// # Safety
/// `frame` 必须指向 [`entry::Frame`]：由 `linux_syscall_entry` 刚刚压好。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn linux_dispatch(frame: *mut entry::Frame) -> u64 {
    static FIRST: AtomicBool = AtomicBool::new(true);
    // SAFETY: 指针来自入口桩的 rsp，指向完整的寄存器帧
    let f = unsafe { &mut *frame };
    if FIRST.swap(false, Ordering::Relaxed) {
        log::info!(
            "[linux] first syscall: nr={} rip={:#x}, rsp={:#x}",
            f.rax,
            f.rip,
            f.rsp
        );
    }

    let a = [f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9];
    match f.rax {
        0 => sys_read(a[0], a[1], a[2]),
        1 => sys_write(a[0], a[1], a[2]),
        2 => sys_open(a[0], a[1], a[2]), // open(path, flags, mode)
        3 => sys_close(a[0]),
        4 => sys_stat(a[0], a[1]), // stat(path, buf)
        5 => sys_fstat(a[0], a[1]),
        8 => sys_lseek(a[0], a[1], a[2]),
        9 => sys_mmap(a[0], a[1], a[2], a[3], a[4], a[5]),
        10 => sys_mprotect(a[0], a[1], a[2]),
        11 => sys_munmap(a[0], a[1]),
        12 => sys_brk(a[0]),
        13 => 0, // rt_sigaction（只记录位图，不投递）
        14 => 0, // rt_sigprocmask
        16 => sys_ioctl(a[0], a[1], a[2]),
        17 => sys_pread64(a[0], a[1], a[2], a[3]),
        20 => sys_writev(a[0], a[1], a[2]),
        21 => sys_access(a[0], a[1]),
        24 => {
            scheduler::yield_now();
            0
        }
        28 => 0, // madvise
        32 => sys_dup(a[0]),
        33 => sys_dup2(a[0], a[1]),
        35 => sys_nanosleep(a[0], a[1]),
        39 => sys_getpid(), // getpid
        60 => sys_exit(a[0]),
        63 => sys_uname(a[0]),
        72 => sys_fcntl(a[0], a[1], a[2]),
        79 => sys_getcwd(a[0], a[1]),
        96 => sys_gettimeofday(a[0], a[1]),
        97 => sys_getrlimit(a[0], a[1]),
        102 => 0, // getuid
        104 => 0, // getgid
        107 => 0, // geteuid
        108 => 0, // getegid
        110 => sys_getppid(),
        131 => 0, // sigaltstack
        157 => 0, // prctl（只支持无害的命名类操作）
        158 => sys_arch_prctl(a[0], a[1]),
        186 => scheduler::current_id().0, // gettid
        201 => scheduler::ticks() * TICK_NS / 1_000_000_000, // time
        202 => sys_futex(a[0], a[1], a[2]), // futex：单线程下直接当无事发生
        204 => sys_getaffinity(a[0], a[1], a[2]),
        217 => sys_getdents64(a[0], a[1], a[2]),
        218 => scheduler::current_id().0, // set_tid_address
        228 => sys_clock_gettime(a[0], a[1]),
        231 => sys_exit(a[0]), // exit_group
        257 => sys_openat(a[0], a[1], a[2], a[3]),
        262 => sys_newfstatat(a[0], a[1], a[2], a[3]),
        267 => err(ENOENT), // readlinkat：glibc 会试 /proc/self/exe，没有 /proc
        269 => sys_faccessat(a[0], a[1], a[2], a[3]),
        273 => 0, // set_robust_list
        292 => sys_dup3(a[0], a[1], a[2]),
        302 => sys_prlimit64(a[0], a[1], a[2], a[3]),
        318 => sys_getrandom(a[0], a[1], a[2]),
        324 => 0,           // membarrier
        332 => err(ENOSYS), // statx（glibc 的 stat 走 newfstatat）
        334 => err(ENOSYS), // rseq（glibc 容忍未实现）
        nr => {
            log::warn!(
                "[linux] unknown syscall {nr} (args {:#x}, {:#x}, {:#x}) from rip {:#x}",
                a[0],
                a[1],
                a[2],
                f.rip
            );
            err(ENOSYS)
        }
    }
}

// ---------------------------------------------------------------------------
// 用户内存
// ---------------------------------------------------------------------------

/// `[ptr, ptr+len)` 是否完整落在用户区间（低地址用户区起，到用户区末端）。
fn in_user_range(ptr: u64, len: u64) -> bool {
    ptr >= paging::USER_SPACE_LOW_BASE && len <= paging::USER_SPACE_END - ptr
}

/// 校验用户指针并转成只读切片。
fn user_bytes(ptr: u64, len: u64) -> Option<&'static [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if len > MAX_IO || !in_user_range(ptr, len) {
        return None;
    }
    // SAFETY: 调用方保证区间已映射可读（缺页会以 page fault 暴露）
    Some(unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) })
}

/// 往用户内存写一个原始字节序列（不做对齐要求）。
fn write_user_bytes(ptr: u64, bytes: &[u8]) -> bool {
    if !in_user_range(ptr, bytes.len() as u64) {
        return false;
    }
    // SAFETY: 区间已校验在用户区内；调用方保证已映射可写
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len()) };
    true
}

// ---------------------------------------------------------------------------
// 系统调用实现
// ---------------------------------------------------------------------------

/// `read(fd, buf, len)`：fd 表驱动的读取。
///
/// - tty（fd 0）：没有按键时挂起当前线程，由键盘中断唤醒——`getchar`
///   之类的交互程序拿到真正的阻塞语义，而不是忙等；
/// - 普通文件：从 fd 游标处复制，游标前移；
/// - `/dev/null`：直接 EOF（返回 0）；
/// - 目录：`-EISDIR`（`readdir` 走 `getdents64`）。
fn sys_read(fd: u64, buf: u64, len: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    let Some(file) = process.fds().lock_irqsave().get(fd).copied() else {
        return err(EBADF);
    };
    if !file.readable() {
        return err(EBADF);
    }
    if len == 0 {
        return 0;
    }
    if !in_user_range(buf, 1) {
        return err(EFAULT);
    }
    match file.kind {
        vfs::Kind::Tty => loop {
            if let Some(ch) = interrupts::take_key() {
                let mut tmp = [0u8; 4];
                let text = ch.encode_utf8(&mut tmp);
                // 只回传 1 字节：本内核的键盘布局产生 ASCII 字符
                // SAFETY: 上面已校验 buf 至少 1 字节可写
                unsafe { core::ptr::write_volatile(buf as *mut u8, text.as_bytes()[0]) };
                return 1;
            }
            interrupts::wait_for_key();
        },
        vfs::Kind::Null => 0,
        vfs::Kind::Dir => err(EISDIR),
        vfs::Kind::File => {
            let mut fds = process.fds().lock_irqsave();
            let Some(entry) = fds.get_mut(fd) else {
                return err(EBADF);
            };
            let data = entry.data;
            let start = entry.offset as usize;
            if start >= data.len() {
                return 0;
            }
            let n = (len.min(MAX_IO) as usize).min(data.len() - start);
            if !write_user_bytes(buf, &data[start..start + n]) {
                return err(EFAULT);
            }
            entry.offset += n as u64;
            n as u64
        }
    }
}

/// `write(fd, buf, len)`：fd 表驱动的写出。
///
/// tty（fd 1/2）原样写到控制台（屏幕 + 串口），`/dev/null` 丢弃字节但
/// 报告成功；普通文件只读，返回 `-EROFS`。
fn sys_write(fd: u64, buf: u64, len: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    let Some(file) = process.fds().lock_irqsave().get(fd).copied() else {
        return err(EBADF);
    };
    if !file.writable() {
        return err(EBADF);
    }
    let Some(bytes) = user_bytes(buf, len) else {
        log::warn!("[linux] write: reject user buffer {buf:#x} len {len}");
        return err(EFAULT);
    };
    match file.kind {
        vfs::Kind::Tty => {
            console::write_raw(bytes);
            len
        }
        vfs::Kind::Null => len,
        vfs::Kind::Dir => err(EISDIR),
        vfs::Kind::File => err(EROFS),
    }
}

/// `writev(fd, iov, iovcnt)`：逐个 `iovec` 写出（stdio 偶尔用它）。
fn sys_writev(fd: u64, iov: u64, count: u64) -> u64 {
    if count > 64 || !in_user_range(iov, count * 16) {
        return err(EINVAL);
    }
    let mut total = 0u64;
    for i in 0..count {
        let entry = iov + i * 16;
        // SAFETY: iovec 数组已在用户区校验，字段按 Linux x86_64 布局读取
        let (base, len) = unsafe {
            (
                core::ptr::read_unaligned(entry as *const u64),
                core::ptr::read_unaligned((entry + 8) as *const u64),
            )
        };
        let n = sys_write(fd, base, len);
        if n > u64::MAX / 2 {
            return n; // 负 errno
        }
        total += n;
    }
    total
}

// ---------------------------------------------------------------------------
// 文件系统调用（VFS + 每进程 fd 表）
// ---------------------------------------------------------------------------

/// 从用户内存读一个 NUL 结尾的路径（最多 256 字节）。
///
/// 与 [`user_bytes`] 同一取舍：只做区间检查，不查页表——缺页会以 page
/// fault 暴露，而不是把内核栈上的任意内容当路径解析。
fn user_cstr(ptr: u64) -> Result<&'static str, u64> {
    if !in_user_range(ptr, 1) {
        return Err(err(EFAULT));
    }
    let limit = (paging::USER_SPACE_END - ptr).min(256);
    let mut len = 0u64;
    while len < limit {
        // SAFETY: ptr 已确认落在用户区，len 不超过用户区剩余长度
        let byte = unsafe { core::ptr::read_volatile((ptr + len) as *const u8) };
        if byte == 0 {
            break;
        }
        len += 1;
    }
    if len == limit {
        return Err(err(ENAMETOOLONG));
    }
    // SAFETY: 同一区间刚刚被逐字节读过，生命周期只到本次系统调用结束
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) };
    core::str::from_utf8(bytes).map_err(|_| err(ENOENT))
}

/// VFS 错误 → Linux 负 errno。
fn map_vfs_error(e: vfs::Error) -> u64 {
    match e {
        vfs::Error::NotFound => err(ENOENT),
        vfs::Error::BadFd => err(EBADF),
        vfs::Error::NoSpace => err(EMFILE),
        vfs::Error::IsDir => err(EISDIR),
        vfs::Error::NotDir => err(ENOTDIR),
        vfs::Error::ReadOnly => err(EROFS),
        vfs::Error::Invalid => err(EINVAL),
    }
}

/// `openat(dirfd, path, flags, mode)` / `open(path, flags, mode)`。
///
/// 本内核没有工作目录，`dirfd`（含 `AT_FDCWD`）被忽略，相对路径按根目录
/// 解释。`O_CREAT` 在只读 ramfs 上无法生效，显式返回 `-EROFS`。
fn sys_openat(_dirfd: u64, path: u64, flags: u64, _mode: u64) -> u64 {
    let name = match user_cstr(path) {
        Ok(name) => name,
        Err(e) => return e,
    };
    let node = match vfs::lookup(name) {
        Ok(node) => node,
        Err(_) => {
            if flags & u64::from(vfs::O_CREAT) != 0 {
                return err(EROFS);
            }
            return err(ENOENT);
        }
    };
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    let flags = flags as u32;
    match process.fds().lock_irqsave().open(node, flags) {
        Ok(fd) => {
            log::debug!("[linux] open `{}` -> fd {fd} (flags {flags:#x})", node.path);
            fd
        }
        Err(e) => map_vfs_error(e),
    }
}

/// `open(path, flags, mode)`（经典入口，等价于 `openat(AT_FDCWD, ...)`）。
fn sys_open(path: u64, flags: u64, mode: u64) -> u64 {
    sys_openat(0, path, flags, mode)
}

/// `close(fd)`：关闭 fd 表中的一项。
fn sys_close(fd: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    match process.fds().lock_irqsave().close(fd) {
        Ok(()) => 0,
        Err(e) => map_vfs_error(e),
    }
}

/// `struct stat`（x86_64 Linux ABI，144 字节）的填充视图。
#[derive(Clone, Copy)]
struct Stat {
    ino: u64,
    mode: u32,
    nlink: u64,
    size: u64,
}

fn node_stat(node: &vfs::Node) -> Stat {
    Stat {
        ino: node.inode,
        mode: node.mode,
        nlink: if node.kind == vfs::Kind::Dir { 2 } else { 1 },
        size: node.data.len() as u64,
    }
}

fn fd_stat(file: &vfs::OpenFile) -> Stat {
    Stat {
        ino: file.inode,
        mode: file.mode,
        nlink: if file.kind == vfs::Kind::Dir { 2 } else { 1 },
        size: file.size(),
    }
}

/// 把 [`Stat`] 写进用户内存的 `struct stat`。
fn write_stat(out: u64, stat: Stat) -> u64 {
    let mut buf = [0u8; 144];
    buf[0..8].copy_from_slice(&0u64.to_le_bytes()); // st_dev
    buf[8..16].copy_from_slice(&stat.ino.to_le_bytes()); // st_ino
    buf[16..24].copy_from_slice(&stat.nlink.to_le_bytes()); // st_nlink
    buf[24..28].copy_from_slice(&stat.mode.to_le_bytes()); // st_mode
    // st_uid/st_gid/__pad0/st_rdev 与三个时间戳保持 0（没有用户与墙钟）
    buf[48..56].copy_from_slice(&(stat.size as i64).to_le_bytes()); // st_size
    buf[56..64].copy_from_slice(&512i64.to_le_bytes()); // st_blksize
    buf[64..72].copy_from_slice(&(stat.size.div_ceil(512) as i64).to_le_bytes());
    if !write_user_bytes(out, &buf) {
        return err(EFAULT);
    }
    0
}

/// `fstat(fd, buf)`：从 fd 描述填 `struct stat`。
fn sys_fstat(fd: u64, out: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    let Some(file) = process.fds().lock_irqsave().get(fd).copied() else {
        return err(EBADF);
    };
    write_stat(out, fd_stat(&file))
}

/// `newfstatat(dirfd, path, buf, flags)`：按路径填 `struct stat`。
fn sys_newfstatat(dirfd: u64, path: u64, out: u64, flags: u64) -> u64 {
    const AT_EMPTY_PATH: u64 = 0x1000;
    let name = match user_cstr(path) {
        Ok(name) => name,
        Err(e) => return e,
    };
    if name.is_empty() {
        if flags & AT_EMPTY_PATH != 0 {
            return sys_fstat(dirfd, out);
        }
        return err(ENOENT);
    }
    match vfs::lookup(name) {
        Ok(node) => write_stat(out, node_stat(node)),
        Err(_) => err(ENOENT),
    }
}

/// `stat(path, buf)`（等价于 `newfstatat(AT_FDCWD, path, buf, 0)`）。
fn sys_stat(path: u64, out: u64) -> u64 {
    sys_newfstatat(0, path, out, 0)
}

/// `access(path, mode)`：只判断存在性（本内核没有用户/权限模型）。
fn sys_access(path: u64, _mode: u64) -> u64 {
    match user_cstr(path) {
        Ok(name) => match vfs::lookup(name) {
            Ok(_) => 0,
            Err(_) => err(ENOENT),
        },
        Err(e) => e,
    }
}

fn sys_faccessat(_dirfd: u64, path: u64, mode: u64, _flags: u64) -> u64 {
    sys_access(path, mode)
}

/// `lseek(fd, offset, whence)`：调整 fd 游标。
fn sys_lseek(fd: u64, offset: u64, whence: u64) -> u64 {
    const SEEK_SET: u64 = 0;
    const SEEK_CUR: u64 = 1;
    const SEEK_END: u64 = 2;
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    let Some(file) = process.fds().lock_irqsave().get(fd).copied() else {
        return err(EBADF);
    };
    let offset = offset as i64;
    let base: i64 = match whence {
        SEEK_SET => 0,
        SEEK_CUR => file.offset as i64,
        SEEK_END if file.kind == vfs::Kind::File => file.size() as i64,
        _ => return err(EINVAL),
    };
    let new = base.saturating_add(offset);
    if new < 0 {
        return err(EINVAL);
    }
    let mut fds = process.fds().lock_irqsave();
    let Some(entry) = fds.get_mut(fd) else {
        return err(EBADF);
    };
    entry.offset = new as u64;
    new as u64
}
/// `pread64(fd, buf, len, offset)`：按给定偏移读，不改 fd 游标。
fn sys_pread64(fd: u64, buf: u64, len: u64, offset: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    let Some(file) = process.fds().lock_irqsave().get(fd).copied() else {
        return err(EBADF);
    };
    if !file.readable() {
        return err(EBADF);
    }
    if file.kind != vfs::Kind::File {
        return err(EINVAL);
    }
    let start = offset as usize;
    if start >= file.data.len() {
        return 0;
    }
    let n = (len.min(MAX_IO) as usize).min(file.data.len() - start);
    if !write_user_bytes(buf, &file.data[start..start + n]) {
        return err(EFAULT);
    }
    n as u64
}

/// `getdents64(fd, buf, len)`：目录项（`.`/`..` + 子项），游标即目录索引。
fn sys_getdents64(fd: u64, buf: u64, len: u64) -> u64 {
    const DT_CHR: u8 = 2;
    const DT_DIR: u8 = 4;
    const DT_REG: u8 = 8;
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    let Some(file) = process.fds().lock_irqsave().get(fd).copied() else {
        return err(EBADF);
    };
    if !file.readable() {
        return err(EBADF);
    }
    if file.kind != vfs::Kind::Dir {
        return err(ENOTDIR);
    }
    let len = len.min(MAX_IO);
    if len == 0 || !in_user_range(buf, len) {
        return err(EFAULT);
    }
    let entries = match vfs::children(file.dir) {
        Ok(entries) => entries,
        Err(e) => return map_vfs_error(e),
    };
    let parent_inode = vfs::lookup(vfs::parent_path(file.dir)).map_or(1, |node| node.inode);
    let total = entries.len() + 2; // "." 与 ".."
    let mut index = file.offset as usize;
    let mut written = 0u64;
    let mut record = [0u8; 280];
    while index < total {
        let (name, inode, dtype) = match index {
            0 => (".", file.inode, DT_DIR),
            1 => ("..", parent_inode, DT_DIR),
            i => {
                let node = entries[i - 2];
                let name = node.path.rsplit('/').next().unwrap_or(node.path);
                let dtype = match node.kind {
                    vfs::Kind::Dir => DT_DIR,
                    vfs::Kind::File => DT_REG,
                    vfs::Kind::Tty | vfs::Kind::Null => DT_CHR,
                };
                (name, node.inode, dtype)
            }
        };
        let rec_len = (19 + name.len() + 1).div_ceil(8) * 8;
        if written + rec_len as u64 > len {
            break;
        }
        record[..8].copy_from_slice(&inode.to_le_bytes()); // d_ino
        record[8..16].copy_from_slice(&((index + 1) as i64).to_le_bytes()); // d_off
        record[16..18].copy_from_slice(&(rec_len as u16).to_le_bytes()); // d_reclen
        record[18] = dtype; // d_type
        record[19..19 + name.len()].copy_from_slice(name.as_bytes());
        if !write_user_bytes(buf + written, &record[..rec_len]) {
            return err(EFAULT);
        }
        written += rec_len as u64;
        index += 1;
    }
    if let Some(entry) = process.fds().lock_irqsave().get_mut(fd) {
        entry.offset = index as u64;
    }
    written
}

/// `ioctl(fd, request, arg)`：tty 的 `TCGETS`/`TIOCGWINSZ`。
///
/// 本内核的 tty 是**原始模式**：read 逐字节返回、没有行规程、也不回显，
/// 因此 `termios` 的四个标志位如实报 0（只有 `c_cflag` 报 8 位字符 +
/// 使能接收，`c_cc[VMIN] = 1`）。`TCSETS*` 接受但不改变任何行为。
fn sys_ioctl(fd: u64, request: u64, arg: u64) -> u64 {
    const TCGETS: u64 = 0x5401;
    const TCSETS: u64 = 0x5402;
    const TCSETSW: u64 = 0x5403;
    const TCSETSF: u64 = 0x5404;
    const TIOCGWINSZ: u64 = 0x5413;
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    let Some(file) = process.fds().lock_irqsave().get(fd).copied() else {
        return err(EBADF);
    };
    if file.kind != vfs::Kind::Tty {
        return err(ENOTTY);
    }
    match request {
        TCGETS => {
            let mut termios = [0u8; 36];
            // c_cflag：CS8 | CREAD；c_cc[VMIN] = 1（每次读至少 1 字节）
            termios[8..12].copy_from_slice(&0xB0u32.to_le_bytes());
            termios[23] = 1;
            if !write_user_bytes(arg, &termios) {
                return err(EFAULT);
            }
            0
        }
        TCSETS | TCSETSW | TCSETSF => 0,
        TIOCGWINSZ => {
            // struct winsize { u16 row, col, xpixel, ypixel }
            let mut winsize = [0u8; 8];
            winsize[0..2].copy_from_slice(&24u16.to_le_bytes());
            winsize[2..4].copy_from_slice(&80u16.to_le_bytes());
            if !write_user_bytes(arg, &winsize) {
                return err(EFAULT);
            }
            0
        }
        _ => err(ENOTTY),
    }
}

/// `dup(fd)`：复制到最小空闲 fd。
fn sys_dup(fd: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    match process.fds().lock_irqsave().dup(fd, 0) {
        Ok(new) => new,
        Err(e) => map_vfs_error(e),
    }
}

fn sys_dup2(fd: u64, new: u64) -> u64 {
    dup_onto(fd, new)
}

fn sys_dup3(fd: u64, new: u64, _flags: u64) -> u64 {
    if fd == new {
        return err(EINVAL);
    }
    dup_onto(fd, new)
}

fn dup_onto(fd: u64, new: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    match process.fds().lock_irqsave().dup_onto(fd, new) {
        Ok(new) => new,
        Err(e) => map_vfs_error(e),
    }
}

/// `fcntl(fd, cmd, arg)`：只实现 glibc/stdio 用得到的几种。
fn sys_fcntl(fd: u64, cmd: u64, arg: u64) -> u64 {
    const F_DUPFD: u64 = 0;
    const F_GETFD: u64 = 1;
    const F_SETFD: u64 = 2;
    const F_GETFL: u64 = 3;
    const F_SETFL: u64 = 4;
    const F_DUPFD_CLOEXEC: u64 = 1030;
    let Some(process) = process::current() else {
        return err(EBADF);
    };
    match cmd {
        F_DUPFD | F_DUPFD_CLOEXEC => match process.fds().lock_irqsave().dup(fd, arg) {
            Ok(new) => new,
            Err(e) => map_vfs_error(e),
        },
        F_GETFD | F_SETFD | F_SETFL => {
            if process.fds().lock_irqsave().get(fd).is_some() {
                0
            } else {
                err(EBADF)
            }
        }
        F_GETFL => match process.fds().lock_irqsave().get(fd) {
            Some(file) => u64::from(file.flags),
            None => err(EBADF),
        },
        _ => err(EINVAL),
    }
}

/// `getcwd(buf, size)`：本内核没有工作目录，答案恒为 `/`。
fn sys_getcwd(buf: u64, size: u64) -> u64 {
    if size < 2 {
        return err(ERANGE);
    }
    if !write_user_bytes(buf, b"/\0") {
        return err(EFAULT);
    }
    2
}

/// `brk(addr)`：调整数据段末尾；`addr == 0` 返回当前 break。
///
/// 只按需向上映射，不收缩（Linux 也允许实现忽略收缩）。
fn sys_brk(addr: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(ENOMEM);
    };
    let pid = process.id.0;
    let Some((start, cur, mapped_end)) = with_state(pid, |s| (s.brk_start, s.brk_cur, s.brk_end))
    else {
        return err(ENOMEM);
    };
    if addr == 0 || addr < start {
        return cur;
    }
    let new_end = (addr + 4095) & !4095;
    let mut page = mapped_end;
    while page < new_end {
        let Some(frame) = alloc_frame() else {
            return err(ENOMEM);
        };
        paging::zero_frame(frame);
        if process
            .address_space()
            .map_user_page(VirtAddr::new(page), frame, PageTableFlags::NO_EXECUTE)
            .is_err()
        {
            dealloc_frame(frame);
            return err(ENOMEM);
        }
        page += 4096;
    }
    with_state(pid, |s| {
        s.brk_cur = addr;
        s.brk_end = new_end;
    });
    addr
}

/// `mmap(addr, len, prot, flags, fd, off)`：只支持匿名私有映射。
fn sys_mmap(addr: u64, len: u64, prot: u64, flags: u64, _fd: u64, _offset: u64) -> u64 {
    if len == 0 {
        return err(EINVAL);
    }
    if flags & MAP_ANONYMOUS == 0 {
        // 本阶段没有文件系统，文件映射无从谈起
        log::warn!("[linux] mmap: only MAP_ANONYMOUS is supported (flags {flags:#x})");
        return err(ENODEV);
    }
    let Some(process) = process::current() else {
        return err(ENOMEM);
    };
    let pages = len.div_ceil(4096);
    let bytes = pages * 4096;
    let base = if flags & MAP_FIXED != 0 {
        addr & !4095
    } else {
        match with_state(process.id.0, |s| {
            let base = s.mmap_next;
            s.mmap_next = base + bytes;
            base
        }) {
            Some(base) => base,
            None => return err(ENOMEM),
        }
    };
    if base < paging::USER_SPACE_LOW_BASE || base + bytes > USER_STACK_TOP {
        return err(ENOMEM);
    }
    if !map_anon(process.address_space(), base, pages, prot) {
        return err(ENOMEM);
    }
    log::debug!("[linux] mmap {bytes} bytes at {base:#x} (prot {prot:#x})");
    base
}

fn map_anon(address_space: &AddressSpace, base: u64, pages: u64, prot: u64) -> bool {
    let extra = if prot & PROT_EXEC != 0 {
        PageTableFlags::empty()
    } else {
        PageTableFlags::NO_EXECUTE
    };
    for i in 0..pages {
        let Some(frame) = alloc_frame() else {
            return false;
        };
        paging::zero_frame(frame);
        if address_space
            .map_user_page(VirtAddr::new(base + i * 4096), frame, extra)
            .is_err()
        {
            dealloc_frame(frame);
            return false;
        }
    }
    true
}

/// `munmap(addr, len)`：解除映射并归还物理帧。
fn sys_munmap(addr: u64, len: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EINVAL);
    };
    let mut page = addr & !4095;
    let end = (addr + len + 4095) & !4095;
    while page < end {
        if let Some(frame) = process.address_space().unmap_user_page(VirtAddr::new(page)) {
            dealloc_frame(frame);
        }
        page += 4096;
    }
    0
}

/// `mprotect(addr, len, prot)`：只调整页标志（不分裂、不分配）。
fn sys_mprotect(addr: u64, len: u64, prot: u64) -> u64 {
    let Some(process) = process::current() else {
        return err(EINVAL);
    };
    let writable = prot & PROT_WRITE != 0;
    let executable = prot & PROT_EXEC != 0;
    let mut page = addr & !4095;
    let end = (addr + len + 4095) & !4095;
    while page < end {
        process
            .address_space()
            .protect_user_page(VirtAddr::new(page), writable, executable);
        page += 4096;
    }
    0
}

/// `arch_prctl(code, addr)`：x86_64 的 TLS 基址设置是静态 glibc 的必需项。
fn sys_arch_prctl(code: u64, addr: u64) -> u64 {
    const ARCH_SET_FS: u64 = 0x1002;
    const ARCH_GET_FS: u64 = 0x1003;
    match code {
        ARCH_SET_FS => {
            scheduler::set_current_fs_base(addr);
            log::debug!("[linux] arch_prctl: fs_base = {addr:#x}");
            0
        }
        ARCH_GET_FS => {
            if !write_user_bytes(addr, &read_fs_base().to_le_bytes()) {
                return err(EFAULT);
            }
            0
        }
        _ => err(EINVAL),
    }
}

/// `uname(buf)`：填 `struct utsname`（6 × 65 字节）。
fn sys_uname(buf: u64) -> u64 {
    const FIELDS: [&str; 6] = [
        "Linux",
        "mhk",
        env!("CARGO_PKG_VERSION"),
        "#1 MHK microkernel",
        "x86_64",
        "(none)",
    ];
    let mut uts = [0u8; 6 * 65];
    for (i, field) in FIELDS.iter().enumerate() {
        let off = i * 65;
        uts[off..off + field.len()].copy_from_slice(field.as_bytes());
    }
    if !write_user_bytes(buf, &uts) {
        return err(EFAULT);
    }
    0
}

/// `getrandom(buf, len, flags)`：用 TSC 做种子的 xorshift 填充。
fn sys_getrandom(buf: u64, len: u64, _flags: u64) -> u64 {
    if len > 256 {
        return err(EINVAL);
    }
    if !in_user_range(buf, len) {
        return err(EFAULT);
    }
    let lo: u32;
    let hi: u32;
    // SAFETY: rdtsc 只读时间戳计数器
    unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    let mut x = ((hi as u64) << 32) | lo as u64 | 1;
    for i in 0..len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        // SAFETY: buf + i 已校验在用户区内
        unsafe { core::ptr::write_volatile((buf + i) as *mut u8, x as u8) };
    }
    len
}

/// `clock_gettime(clk, ts)`：用节拍数换算（分辨率 = 一个 PIT 周期）。
fn sys_clock_gettime(_clock: u64, ts: u64) -> u64 {
    let ns = scheduler::ticks() * TICK_NS;
    let sec = ns / 1_000_000_000;
    let nsec = ns % 1_000_000_000;
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&sec.to_le_bytes());
    out[8..].copy_from_slice(&nsec.to_le_bytes());
    if !write_user_bytes(ts, &out) {
        return err(EFAULT);
    }
    0
}

/// `gettimeofday(tv, tz)`：`tv` 为 `{i64 sec, i64 usec}`。
fn sys_gettimeofday(tv: u64, _tz: u64) -> u64 {
    if tv == 0 {
        return 0;
    }
    let ns = scheduler::ticks() * TICK_NS;
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    out[8..].copy_from_slice(&((ns % 1_000_000_000) / 1000).to_le_bytes());
    if !write_user_bytes(tv, &out) {
        return err(EFAULT);
    }
    0
}

/// `nanosleep(req, rem)`：换算成节拍后挂起，由时钟中断唤醒。
fn sys_nanosleep(req: u64, _rem: u64) -> u64 {
    if !in_user_range(req, 16) {
        return err(EFAULT);
    }
    // SAFETY: req 已在用户区校验
    let (sec, nsec) = unsafe {
        (
            core::ptr::read_unaligned(req as *const u64),
            core::ptr::read_unaligned((req + 8) as *const u64),
        )
    };
    let ns = sec.saturating_mul(1_000_000_000).saturating_add(nsec);
    let ticks = (ns / TICK_NS).max(1);
    scheduler::sleep_until(scheduler::ticks() + ticks);
    scheduler::block_current();
    scheduler::cancel_sleep();
    0
}

/// `getrlimit(resource, rlim)` / `prlimit64` 的公共填充。
fn fill_rlimit(resource: u64, out: u64) -> u64 {
    let (cur, max): (u64, u64) = match resource {
        // RLIMIT_STACK：报 8 MiB，glibc 据此决定线程栈大小
        3 => (8 * 1024 * 1024, 8 * 1024 * 1024),
        // RLIMIT_NOFILE
        7 => (1024, 1024),
        _ => (1024 * 1024, 1024 * 1024),
    };
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&cur.to_le_bytes());
    bytes[8..].copy_from_slice(&max.to_le_bytes());
    if !write_user_bytes(out, &bytes) {
        return err(EFAULT);
    }
    0
}

fn sys_getrlimit(resource: u64, rlim: u64) -> u64 {
    fill_rlimit(resource, rlim)
}

fn sys_prlimit64(_pid: u64, resource: u64, _new: u64, old: u64) -> u64 {
    if old == 0 {
        return 0;
    }
    fill_rlimit(resource, old)
}

/// `sched_getaffinity(pid, len, mask)`：单核 → 只有 CPU0。
fn sys_getaffinity(_pid: u64, len: u64, mask: u64) -> u64 {
    if len < 8 {
        return err(EINVAL);
    }
    if !write_user_bytes(mask, &1u64.to_le_bytes()) {
        return err(EFAULT);
    }
    8
}

/// `futex(uaddr, op, val)`：单线程下不存在真正的等待者。
///
/// 返回 0 表示「已唤醒」，调用方会重新检查条件，不会挂死。
fn sys_futex(_uaddr: u64, _op: u64, _val: u64) -> u64 {
    0
}

/// `getpid()`：当前进程 pid（内核线程返回 1 兜底）。
fn sys_getpid() -> u64 {
    process::current().map_or(1, |p| p.id.0)
}

/// `getppid()`：本内核没有父子关系，统一报 1（init）。
fn sys_getppid() -> u64 {
    1
}

/// `exit(code)` / `exit_group(code)`：结束当前用户线程。
///
/// 注意 glibc 在调用本系统调用**之前**已经跑完 `atexit` 与 stdio 刷新，
/// 所以这里的日志顺序天然是「先看到用户输出，再看到退出记录」。
fn sys_exit(code: u64) -> ! {
    let tid = scheduler::current_id();
    log::info!(
        "[linux] thread {} exited from ring3 with code {code}",
        tid.0
    );
    scheduler::thread_exit();
}
