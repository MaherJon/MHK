//! 中断描述符表（IDT）：注册 CPU 异常处理。
use spin::Once;
use x86_64::PrivilegeLevel;
use x86_64::VirtAddr;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

use crate::arch::x86_64::gdt;
use crate::arch::x86_64::interrupts::{self, InterruptIndex};

static IDT: Once<InterruptDescriptorTable> = Once::new();

/// 构建并加载 IDT。
pub fn init() {
    let idt = IDT.call_once(|| {
        let mut idt = InterruptDescriptorTable::new();
        unsafe {
            idt.breakpoint.set_handler_fn(breakpoint_handler);
            idt.page_fault.set_handler_fn(page_fault_handler);
            idt.general_protection_fault.set_handler_fn(gpf_handler);
            idt.double_fault
                .set_handler_fn(double_fault_handler)
                .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
            // 其余异常入口
            idt.non_maskable_interrupt.set_handler_fn(nmi_handler);
            idt.invalid_opcode.set_handler_fn(invalid_opcode_handler);
            idt.stack_segment_fault
                .set_handler_fn(stack_segment_fault_handler);
            idt.segment_not_present
                .set_handler_fn(segment_not_present_handler);
            idt.machine_check.set_handler_fn(machine_check_handler);
            idt.simd_floating_point.set_handler_fn(simd_fp_handler);
            // 硬件中断（8259 PIC 已重映射到 32..47）
            idt[usize::from(InterruptIndex::Timer.as_u8())]
                .set_handler_fn(interrupts::timer_handler);
            idt[usize::from(InterruptIndex::Keyboard.as_u8())]
                .set_handler_fn(interrupts::keyboard_handler);
            // 系统调用入口：与硬件中断共用一个 IDT，但必须允许 ring3 主动
            // 陷入（DPL=3）。处理桩自行保存寄存器并开中断，见 syscall 模块。
            idt[usize::from(crate::syscall::SYSCALL_VECTOR)]
                .set_handler_addr(VirtAddr::new(crate::syscall::entry_addr()))
                .set_privilege_level(PrivilegeLevel::Ring3);
        }
        idt
    });
    idt.load();
    log::info!("IDT loaded");
}

extern "x86-interrupt" fn breakpoint_handler(stack_frame: InterruptStackFrame) {
    log::info!("EXCEPTION: BREAKPOINT\n{stack_frame:#?}");
}

extern "x86-interrupt" fn page_fault_handler(
    stack_frame: InterruptStackFrame,
    error_code: PageFaultErrorCode,
) {
    // TODO: 缺页处理（按需分页 / 内存交换）
    panic!("EXCEPTION: PAGE FAULT ({error_code:?})\n{stack_frame:#?}");
}

extern "x86-interrupt" fn gpf_handler(stack_frame: InterruptStackFrame, error_code: u64) {
    log::error!("EXCEPTION: GENERAL PROTECTION FAULT ({error_code})\n{stack_frame:#?}");
    // 无法恢复，挂起等待调试
    crate::arch::x86_64::hlt_loop();
}

extern "x86-interrupt" fn double_fault_handler(
    stack_frame: InterruptStackFrame,
    _error_code: u64,
) -> ! {
    // 双重故障必须通过 IST 切换到独立内核栈处理
    panic!("EXCEPTION: DOUBLE FAULT\n{stack_frame:#?}");
}

extern "x86-interrupt" fn nmi_handler(stack_frame: InterruptStackFrame) {
    log::error!("EXCEPTION: NMI\n{stack_frame:#?}");
    crate::arch::x86_64::hlt_loop();
}

extern "x86-interrupt" fn invalid_opcode_handler(stack_frame: InterruptStackFrame) {
    log::error!("EXCEPTION: INVALID OPCODE\n{stack_frame:#?}");
    crate::arch::x86_64::hlt_loop();
}

extern "x86-interrupt" fn stack_segment_fault_handler(
    stack_frame: InterruptStackFrame,
    error_code: u64,
) {
    log::error!("EXCEPTION: STACK-SEGMENT FAULT ({error_code})\n{stack_frame:#?}");
    crate::arch::x86_64::hlt_loop();
}

extern "x86-interrupt" fn segment_not_present_handler(
    stack_frame: InterruptStackFrame,
    error_code: u64,
) {
    log::error!("EXCEPTION: SEGMENT NOT PRESENT ({error_code})\n{stack_frame:#?}");
    crate::arch::x86_64::hlt_loop();
}

extern "x86-interrupt" fn machine_check_handler(stack_frame: InterruptStackFrame) -> ! {
    panic!("EXCEPTION: MACHINE CHECK\n{stack_frame:#?}");
}

extern "x86-interrupt" fn simd_fp_handler(stack_frame: InterruptStackFrame) {
    log::error!("EXCEPTION: SIMD FLOATING-POINT\n{stack_frame:#?}");
    crate::arch::x86_64::hlt_loop();
}
