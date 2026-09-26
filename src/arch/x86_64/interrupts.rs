//! 硬件中断：8259 PIC 重映射与时钟 / 键盘中断处理。
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicU64, Ordering};
use pc_keyboard::{layouts, DecodedKey, HandleControl, Keyboard, ScancodeSet1};
use pic8259::ChainedPics;
use spin::{Mutex, Once};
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

// ---------------------------------------------------------------------------
// 键盘：PS/2 扫描码解码 + 已解码字符队列
// ---------------------------------------------------------------------------

/// 已解码按键队列容量（满则丢弃新键）。
const KEY_QUEUE_CAP: usize = 64;

static KEYBOARD: Once<Mutex<Keyboard<layouts::Us104Key, ScancodeSet1>>> = Once::new();
static KEY_QUEUE: Mutex<VecDeque<char>> = Mutex::new(VecDeque::new());
/// 因队列满而被丢弃的按键数（诊断用）。
static DROPPED_KEYS: AtomicU64 = AtomicU64::new(0);

/// 取出一个已解码按键；无按键时返回 None。
pub fn take_key() -> Option<char> {
    KEY_QUEUE.lock().pop_front()
}

/// 因队列满丢弃的按键数（诊断用）。
pub fn dropped_keys() -> u64 {
    DROPPED_KEYS.load(Ordering::Relaxed)
}

pub extern "x86-interrupt" fn keyboard_handler(_stack_frame: InterruptStackFrame) {
    let mut port = Port::new(0x60);
    let scancode: u8 = unsafe { port.read() };

    let keyboard = KEYBOARD.call_once(|| {
        Mutex::new(Keyboard::new(
            ScancodeSet1::new(),
            layouts::Us104Key,
            HandleControl::Ignore,
        ))
    });

    let mut kb = keyboard.lock();
    if let Ok(Some(event)) = kb.add_byte(scancode) {
        if let Some(key) = kb.process_keyevent(event) {
            drop(kb); // 释放键盘锁后再拿按键队列锁，避免嵌套持锁
            let ch = match key {
                DecodedKey::Unicode(c) => c,
                DecodedKey::RawKey(_) => return finish_keyboard_eoi(),
            };
            {
                let mut queue = KEY_QUEUE.lock();
                if queue.len() >= KEY_QUEUE_CAP {
                    DROPPED_KEYS.fetch_add(1, Ordering::Relaxed);
                    return finish_keyboard_eoi();
                }
                queue.push_back(ch);
            }
            // 唤醒控制台服务线程消费新按键
            crate::server::console_server::wake_server();
        }
    }
    finish_keyboard_eoi();
}

/// 键盘中断收尾：向 PIC 发送 EOI。
fn finish_keyboard_eoi() {
    unsafe {
        PICS.lock()
            .notify_end_of_interrupt(InterruptIndex::Keyboard.as_u8());
    }
}
