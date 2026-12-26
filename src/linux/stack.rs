//! Linux 初始进程栈：`argc / argv / envp / auxv`。
//!
//! 真实 C 运行库不读内核结构体，它只从入口处的 `rsp` 往下读这一套布局。
//! 少了 `auxv`（尤其 `AT_PHDR`/`AT_PAGESZ`/`AT_RANDOM`），glibc 的
//! `_dl_aux_init` 会拿到零，随后 TLS 与栈保护初始化全部错位。
//!
//! 栈页由 [`crate::process::spawn_linux`] 提前映射好并把物理帧交进来：
//! 装载发生在内核线程上下文，此时活动地址空间未必是目标进程，因此这里
//! 一律经 physmap 按帧写入，不走用户虚拟地址。
use x86_64::structures::paging::{PageSize, PhysFrame, Size4KiB};

use crate::memory::paging;
use crate::process::USER_STACK_TOP;
use crate::process::elf::Image;

/// auxv 类型（`include/uapi/linux/auxvec.h`）。
const AT_NULL: u64 = 0;
const AT_PHDR: u64 = 3;
const AT_PHENT: u64 = 4;
const AT_PHNUM: u64 = 5;
const AT_PAGESZ: u64 = 6;
const AT_BASE: u64 = 7;
const AT_FLAGS: u64 = 8;
const AT_ENTRY: u64 = 9;
const AT_UID: u64 = 11;
const AT_EUID: u64 = 12;
const AT_GID: u64 = 13;
const AT_EGID: u64 = 14;
const AT_PLATFORM: u64 = 15;
const AT_CLKTCK: u64 = 17;
const AT_SECURE: u64 = 23;
const AT_RANDOM: u64 = 25;
const AT_EXECFN: u64 = 31;

/// 构造初始栈并返回进程首次进入 ring3 时的 `rsp`。
///
/// `frames[i]` 对应虚拟页 `[USER_STACK_TOP - (i+1) * 4096, USER_STACK_TOP - i * 4096)`。
pub fn build(frames: &[PhysFrame<Size4KiB>], name: &'static str, image: &Image) -> u64 {
    let mut sp = USER_STACK_TOP;

    // 1) 字符串区（地址最高的部分）
    let execfn = push_cstr(frames, &mut sp, name);
    let platform = push_cstr(frames, &mut sp, "x86_64");

    // 2) AT_RANDOM：16 字节，16 对齐（glibc 用它初始化栈保护与指针混淆）
    sp -= 16;
    sp &= !0xF;
    write_user(frames, sp, &random_bytes());
    let random = sp;

    // 3) auxv：静态 glibc 启动时读的全部信息都来自这里
    let auxv: [(u64, u64); 16] = [
        (AT_PAGESZ, Size4KiB::SIZE),
        (AT_PHDR, image.phdr),
        (AT_PHENT, u64::from(image.phentsize)),
        (AT_PHNUM, u64::from(image.phnum)),
        (AT_ENTRY, image.entry.as_u64()),
        (AT_BASE, 0),
        (AT_FLAGS, 0),
        (AT_UID, 0),
        (AT_EUID, 0),
        (AT_GID, 0),
        (AT_EGID, 0),
        (AT_SECURE, 0),
        (AT_RANDOM, random),
        (AT_EXECFN, execfn),
        (AT_PLATFORM, platform),
        (AT_CLKTCK, 100),
    ];

    // 4) 栈顶布局：[argc][argv0][NULL][NULL(envp)][auxv...][AT_NULL, 0]
    const ARGC: u64 = 1;
    let words = 1 + ARGC as usize + 1 + 1 + auxv.len() * 2 + 2;
    // 16 字节对齐：glibc 的 _start 在入口处 `and $~15, %rsp`，但按 ABI
    // 先对齐更接近 Linux 的行为（传参前 rsp 必须 16 对齐）
    let base = (sp - (words as u64) * 8) & !0xF;

    let mut cursor = base;
    write_u64(frames, &mut cursor, ARGC);
    // argv[0]：复用 AT_EXECFN 的那段字符串
    write_u64(frames, &mut cursor, execfn);
    write_u64(frames, &mut cursor, 0); // argv 结束
    write_u64(frames, &mut cursor, 0); // envp 为空
    for (key, value) in auxv {
        write_u64(frames, &mut cursor, key);
        write_u64(frames, &mut cursor, value);
    }
    write_u64(frames, &mut cursor, AT_NULL);
    write_u64(frames, &mut cursor, 0);

    debug_assert_eq!(cursor, base + (words as u64) * 8);
    base
}

/// 把 `s` + NUL 压到栈上，返回字符串起始虚拟地址。
fn push_cstr(frames: &[PhysFrame<Size4KiB>], sp: &mut u64, s: &str) -> u64 {
    *sp -= s.len() as u64 + 1;
    let mut bytes = alloc::vec::Vec::with_capacity(s.len() + 1);
    bytes.extend_from_slice(s.as_bytes());
    bytes.push(0);
    write_user(frames, *sp, &bytes);
    *sp
}

fn write_u64(frames: &[PhysFrame<Size4KiB>], cursor: &mut u64, value: u64) {
    write_user(frames, *cursor, &value.to_le_bytes());
    *cursor += 8;
}

/// 经 physmap 把 `bytes` 写进栈页（可能跨页）。
fn write_user(frames: &[PhysFrame<Size4KiB>], virt: u64, bytes: &[u8]) {
    let mut done = 0usize;
    while done < bytes.len() {
        let addr = virt + done as u64;
        let page = addr & !(Size4KiB::SIZE - 1);
        // 栈页 i 覆盖 [TOP - (i+1)*4K, TOP - i*4K)
        let index = (USER_STACK_TOP - page) / Size4KiB::SIZE;
        assert!(
            index >= 1 && index <= frames.len() as u64,
            "linux stack overflow: {addr:#x} outside mapped stack pages"
        );
        let frame = frames[(index - 1) as usize];
        let offset = (addr - page) as usize;
        let n = (Size4KiB::SIZE as usize - offset).min(bytes.len() - done);
        let dst =
            paging::phys_to_virt(frame.start_address()).expect("linux stack: physmap unavailable");
        // SAFETY: 目标帧由进程加载器独占分配，[offset, offset+n) 不越出一页
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes[done..].as_ptr(),
                dst.as_mut_ptr::<u8>().add(offset),
                n,
            );
        }
        done += n;
    }
}

/// 16 字节伪随机（TSC 做种子的 xorshift）。
///
/// 只用于 glibc 的栈保护/指针混淆初值，不需要密码学强度；QEMU 的 TCG
/// 也未必支持 RDRAND，用 TSC 可以保证在任何环境下都能跑。
fn random_bytes() -> [u8; 16] {
    let lo: u32;
    let hi: u32;
    // SAFETY: rdtsc 只读时间戳计数器，不访问内存
    unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    let mut x = ((hi as u64) << 32) | lo as u64 | 1;
    let mut out = [0u8; 16];
    for chunk in out.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        chunk.copy_from_slice(&x.to_le_bytes());
    }
    out
}
