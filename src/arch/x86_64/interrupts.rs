//! 硬件中断：8259 PIC 重映射与时钟 / 键盘中断处理。
use pic8259::ChainedPics;
use spin::Mutex;
use x86_64::instructions::port::Port;
use x86_64::structures::idt::InterruptStackFrame;

use crate::task;

pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

pub static PICS: Mutex<ChainedPics> =
    Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });

/// 需要处理的中断在 IDT 中的索引。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = PIC_1_OFFSET,
    Keyboard,
}

impl InterruptIndex {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// 重映射 PIC 并开启中断。
pub fn init() {
    unsafe {
        PICS.lock().initialize();
        // 仅放行 IRQ0（时钟）与 IRQ1（键盘）
        PICS.lock().write_masks(0b1111_1100, 0b1111_1111);
    }
    x86_64::instructions::interrupts::enable();
    log::info!("interrupts enabled (PIC remapped, IRQ0/IRQ1 unmasked)");
}

pub extern "x86-interrupt" fn timer_handler(_stack_frame: InterruptStackFrame) {
    task::scheduler::tick();
    unsafe {
        PICS.lock()
            .notify_end_of_interrupt(InterruptIndex::Timer.as_u8());
    }
}

pub extern "x86-interrupt" fn keyboard_handler(_stack_frame: InterruptStackFrame) {
    let mut port = Port::new(0x60);
    let scancode: u8 = unsafe { port.read() };
    // TODO: 使用 pc-keyboard crate 解析 PS/2 扫描码并接入输入子系统
    log::debug!("keyboard scancode: {scancode:#04x}");
    unsafe {
        PICS.lock()
            .notify_end_of_interrupt(InterruptIndex::Keyboard.as_u8());
    }
}
