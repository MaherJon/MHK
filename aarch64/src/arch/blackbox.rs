//! 黑匣子：把启动日志写进 DRAM 里一块「Android 不会碰」的区域。
//!
//! 手机上没有任何可见输出（LK 在跳转前关屏、debug UART 要焊线），所以内核
//! 死在哪儿只能靠事后取证：日志写进 splash 保留区尾部（Linux 不会映射保留区，
//! 因此不会被 Android 覆盖），复位回 Android 后用 `/dev/mem` 读出来。
//!
//! 两个前提：
//! 1. 只能**热复位**（DRAM 内容才能保住），见 [`crate::arch::wdt`] 与 PSCI；
//! 2. 写完必须做 cache clean，复位不会替我们刷 cache。
use core::arch::asm;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// 日志区大小（每次写都整段 clean，4 KiB 足够放几十行）。
const CAPACITY: usize = 4096;
/// 魔数：`MHKBOOT1`，取证时先用它确认这块区域是我们写的。
const MAGIC: &[u8; 8] = b"MHKBOOT1";

/// 日志区物理基址（0 表示未启用，所有写入都变成空操作）。
static BASE: AtomicU64 = AtomicU64::new(0);
/// 已写字节数（不含 12 字节头）。
static LEN: AtomicUsize = AtomicUsize::new(0);

/// 用 splash 保留区尾部的 2 MiB 作为日志区。
pub fn set_from_splash(splash: Option<(u64, u64)>) {
    let Some((base, size)) = splash else {
        return;
    };
    // 取保留区最后 2 MiB 起：MDP 只扫前面那几帧，尾部没人用
    let tail = base + size.saturating_sub(2 * 1024 * 1024);
    BASE.store(tail, Ordering::Relaxed);
}

pub fn base() -> u64 {
    BASE.load(Ordering::Relaxed)
}

/// 清空日志区并写入魔数。
pub fn reset(tag: &str) {
    LEN.store(0, Ordering::Relaxed);
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: base 落在 splash 保留区内，MMU 恒等映射覆盖这一段物理内存
    unsafe {
        let dst = base as *mut u8;
        core::ptr::copy_nonoverlapping(MAGIC.as_ptr(), dst, MAGIC.len());
        core::ptr::write_volatile(dst.add(8) as *mut u32, 0);
    }
    write_str(tag);
    write_str("\n");
}

/// 追加一段文本（超出容量就丢弃尾部）。
pub fn write_str(text: &str) {
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let mut len = LEN.load(Ordering::Relaxed);
    // SAFETY: 同上；日志区专供本模块使用，单核引导阶段不会有并发写
    unsafe {
        for &byte in text.as_bytes() {
            if len >= CAPACITY {
                break;
            }
            core::ptr::write_volatile((base as *mut u8).add(12 + len), byte);
            len += 1;
        }
        core::ptr::write_volatile((base as *mut u8).add(8) as *mut u32, len as u32);
    }
    LEN.store(len, Ordering::Relaxed);
    flush(base, 12 + len);
}

/// `core::fmt` 适配。
pub fn write_fmt(args: core::fmt::Arguments) {
    use core::fmt::Write;
    struct Sink;
    impl Write for Sink {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            write_str(s);
            Ok(())
        }
    }
    let _ = Sink.write_fmt(args);
}

/// 把日志区 clean 到内存：复位不会刷 cache，不 clean 就取不到内容。
fn flush(base: u64, len: usize) {
    let end = base + len as u64;
    // SAFETY: DC CVAC 只做 cache clean，不改变内存内容
    unsafe {
        let mut addr = base & !63;
        while addr < end {
            asm!("dc cvac, {}", in(reg) addr);
            addr += 64;
        }
        asm!("dsb sy");
    }
}
