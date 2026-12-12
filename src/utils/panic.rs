//! 全局 panic handler 与内存分配失败钩子。
use core::alloc::Layout;
use core::panic::PanicInfo;

use crate::arch;

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // 关中断，避免 panic 输出过程被中断打断
    x86_64::instructions::interrupts::disable();
    crate::utils::console::panic_print(info);
    arch::x86_64::hlt_loop()
}

/// 堆分配失败时触发（自定义 target 必须提供该钩子）。
#[alloc_error_handler]
fn alloc_error_handler(layout: Layout) -> ! {
    panic!("allocation error: {layout:?}")
}
