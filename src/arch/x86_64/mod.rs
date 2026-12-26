//! x86_64 架构支持：GDT、IDT、中断控制器、上下文切换。
pub mod context;
pub mod gdt;
pub mod idt;
pub mod interrupts;
pub mod usermode;

/// 初始化架构层：SSE -> GDT/TSS -> IDT -> PIC 并开中断。
pub fn init() {
    enable_sse();
    gdt::init();
    idt::init();
    interrupts::init();
}

/// 打开 SSE（x87/SSE 状态保存）。
///
/// 内核自己是 `-mmx,-sse,+soft-float` 编译的，但 **用户态程序**（主机 gcc
/// 编出来的 glibc 静态程序）会用 `movd`/`movaps` 之类的 SSE 指令；若
/// `CR4.OSFXSR` 未置位，这些指令在 ring3 直接触发 #UD。bootloader 0.9
/// 的 `sse` 特性未启用，因此由内核自己打开。
fn enable_sse() {
    use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};

    // CR0：清 EM（不模拟协处理器）、清 TS（不做惰性切换）、置 MP
    let mut cr0 = Cr0::read();
    cr0.remove(Cr0Flags::EMULATE_COPROCESSOR | Cr0Flags::TASK_SWITCHED);
    cr0.insert(Cr0Flags::MONITOR_COPROCESSOR);
    // SAFETY: 只改写协处理器相关的控制位，取值在 Intel SDM 允许范围内
    unsafe { Cr0::write(cr0) };

    // CR4：置 OSFXSR 与 OSXMMEXCPT_ENABLE，允许 FXSAVE/FXRSTOR 与 SIMD 异常
    let mut cr4 = Cr4::read();
    cr4.insert(Cr4Flags::OSFXSR | Cr4Flags::OSXMMEXCPT_ENABLE);
    // SAFETY: 同上
    unsafe { Cr4::write(cr4) };
    log::info!("SSE enabled (CR0/CR4 configured for user FPU/SIMD)");
}

/// 等待下一个中断（低功耗等待）。
#[inline]
pub fn hlt() {
    x86_64::instructions::hlt();
}

/// 无限挂起，用于不返回的路径（如 panic）。
pub fn hlt_loop() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}
