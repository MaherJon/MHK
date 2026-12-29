/* 中断描述符表（IDT）。
 *
 * 256 个门，异常向量 0..31 全部指向 boot/isr.S 的桩；#DF 走 IST1，
 * 因为双故障发生时原来的栈很可能已经不可用。0x80 留给系统调用（DPL=3）。
 * 这一阶段还不开硬件中断（IF=0），PIC 只是完成重映射与屏蔽。
 */
#ifndef MHK_IDT_H
#define MHK_IDT_H

#include "types.h"
#include "gdt.h"

#define IDT_ENTRIES     256
#define IDT_KERNEL_CODE GDT_KERNEL_CODE /* 选择子与 GDT 一致 */
#define IDT_SYSCALL     0x80

void idt_init(void);

void idt_query(u64 *base, u16 *limit);
/* 读某个门的 IST 索引，用于自检 #DF 是否真的挂在 IST1 上。 */
u8 idt_gate_ist(unsigned vector);

#endif
