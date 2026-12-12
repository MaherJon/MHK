//! x86_64 架构支持：GDT、IDT、中断控制器、上下文切换。
pub mod context;
pub mod gdt;
pub mod idt;
pub mod interrupts;
pub mod usermode;

/// 初始化架构层：GDT/TSS -> IDT -> PIC 并开中断。
pub fn init() {
    gdt::init();
    idt::init();
    interrupts::init();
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
