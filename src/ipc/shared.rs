//! 共享帧块：零拷贝消息的载荷载体。
//!
//! 普通消息把字节复制进 `Vec`，一次大载荷就多一次全量拷贝。这里改为
//! **传递句柄**：发送方申请一块物理帧、写入内容，随后把引用计数的句柄
//! 放进消息；接收方拿到的是同一块内存，全程不复制字节，最后一个句柄
//! 释放时帧才回到帧分配器。
//!
//! 为什么用「一帧一块」（4 KiB）而不是连续多帧：位图帧分配器不保证
//! 连续，只有单帧才能给出连续的 `&[u8]` 视图。更大的载荷由调用方按
//! 4 KiB 分块链式发送（与 Mach 的 out-of-line 内存、L4 的 grant 同一思路）。
//!
//! TODO: 多帧描述符链；映射进用户地址空间（P3 随进程对象一起做）。
use alloc::sync::Arc;

use x86_64::VirtAddr;
use x86_64::structures::paging::{PageSize, PhysFrame, Size4KiB};

use crate::memory::{frame_allocator, paging};

/// 单块容量：恰好一帧。
pub const BLOCK_SIZE: usize = Size4KiB::SIZE as usize;

/// 共享帧块句柄（可克隆：克隆只增加引用计数，不复制数据）。
///
/// 可变访问要求「独占」（引用计数为 1）：一旦发送或克隆出去，就只剩
/// 只读视图，从而在类型层面避免读写竞争。
#[derive(Debug, Clone)]
pub struct SharedBuf {
    inner: Arc<SharedFrame>,
}

/// 帧块本体：物理帧 + 全量映射区内的虚拟地址 + 实际使用长度。
#[derive(Debug)]
struct SharedFrame {
    frame: PhysFrame<Size4KiB>,
    /// 该帧在物理内存全量映射区中的虚拟地址。
    virt: VirtAddr,
    /// 实际使用字节数（≤ [`BLOCK_SIZE`]）。
    len: usize,
}

impl SharedFrame {
    fn bytes(&self) -> &[u8] {
        // SAFETY: virt 指向本句柄独占持有的物理帧，len ≤ 帧长，
        // 且 `&self` 保证期间无人可变访问
        unsafe { core::slice::from_raw_parts(self.virt.as_ptr(), self.len) }
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `&mut self` 且块由本句柄独占（调用方经 Arc::get_mut 保证），
        // len ≤ 帧长
        unsafe { core::slice::from_raw_parts_mut(self.virt.as_mut_ptr(), self.len) }
    }
}

impl Drop for SharedFrame {
    fn drop(&mut self) {
        // 必须在任务上下文执行：帧分配器内部是一把自旋锁
        frame_allocator::dealloc_frame(self.frame);
    }
}

impl SharedBuf {
    /// 申请一块共享帧（`len` 字节，1..=[`BLOCK_SIZE`]），内容清零。
    ///
    /// 清零是为了不把上一任持有者的残留数据泄漏给下一个使用者。
    pub fn new(len: usize) -> Option<Self> {
        if len == 0 || len > BLOCK_SIZE {
            return None;
        }
        let frame = frame_allocator::alloc_frame()?;
        let Some(virt) = paging::phys_to_virt(frame.start_address()) else {
            frame_allocator::dealloc_frame(frame);
            return None;
        };
        // SAFETY: 整帧归本块独占，全量映射区覆盖该物理地址
        unsafe { core::ptr::write_bytes(virt.as_mut_ptr::<u8>(), 0, BLOCK_SIZE) };
        Some(SharedBuf {
            inner: Arc::new(SharedFrame { frame, virt, len }),
        })
    }

    /// 从字节切片构造（这一处复制发生在生产端，消息传递本身不复制）。
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        let mut buf = Self::new(data.len())?;
        buf.as_mut_slice()?.copy_from_slice(data);
        Some(buf)
    }

    /// 块长度（字节）。
    pub fn len(&self) -> usize {
        self.inner.len
    }

    /// 块是否为空（恒为 false：长度至少 1 字节）。
    pub fn is_empty(&self) -> bool {
        self.inner.len == 0
    }

    /// 只读视图。
    pub fn as_slice(&self) -> &[u8] {
        self.inner.bytes()
    }

    /// 可写视图；句柄已被克隆/发送（引用计数 > 1）时返回 None。
    pub fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        let inner = Arc::get_mut(&mut self.inner)?;
        Some(inner.bytes_mut())
    }

    /// 当前引用计数（诊断：>1 表示正被多方共享）。
    pub fn ref_count(&self) -> usize {
        Arc::strong_count(&self.inner)
    }

    /// 数据所在的虚拟地址（诊断：收发双方地址相同即证明没有复制）。
    pub fn addr(&self) -> usize {
        self.inner.virt.as_u64() as usize
    }

    /// 数据所在的物理地址（诊断用）。
    pub fn phys_addr(&self) -> u64 {
        self.inner.frame.start_address().as_u64()
    }
}
