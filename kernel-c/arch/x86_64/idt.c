#include "idt.h"
#include "gdt.h"
#include "kprintf.h"
#include "kstring.h"

#define GATE_PRESENT     0x80
#define GATE_TYPE_INTR64 0x0E /* 0xE = 64 位中断门（进入时自动清 IF） */

#define VECTOR_DOUBLE_FAULT 8
#define IST_DF              1 /* IST1 = TSS.ist[0] */

struct idt_entry {
    u16 offset_low;
    u16 selector;
    u8 ist;
    u8 type_attr;
    u16 offset_mid;
    u32 offset_high;
    u32 reserved;
} __attribute__((packed));

struct idt_ptr {
    u16 limit;
    u64 base;
} __attribute__((packed));

static struct idt_entry idt[IDT_ENTRIES];
static struct idt_ptr idtr;

extern u64 isr_stub_table[32];
extern u64 irq_stub_table[16];
extern void isr128(void);

static void set_gate(unsigned vector, u64 handler, u8 dpl, u8 ist)
{
    struct idt_entry *entry = &idt[vector];

    entry->offset_low = (u16)(handler & 0xFFFFUL);
    entry->selector = (u16)IDT_KERNEL_CODE;
    entry->ist = (u8)(ist & 0x7);
    entry->type_attr = (u8)(GATE_PRESENT | ((dpl & 0x3) << 5) | GATE_TYPE_INTR64);
    entry->offset_mid = (u16)((handler >> 16) & 0xFFFFUL);
    entry->offset_high = (u32)(handler >> 32);
    entry->reserved = 0;
}

void idt_init(void)
{
    memset(idt, 0, sizeof idt);

    for (unsigned vector = 0; vector < 32; vector++) {
        set_gate(vector, isr_stub_table[vector], 0,
                 vector == VECTOR_DOUBLE_FAULT ? IST_DF : 0);
    }
    /* 系统调用门：DPL=3 允许用户态触发（现在还没有用户态，先备好） */
    set_gate(IDT_SYSCALL, (u64)isr128, 3, 0);

    /* 硬件中断：PIC 重映射后的 IRQ0..15 -> 向量 32..47 */
    for (unsigned irq = 0; irq < 16; irq++) {
        set_gate(32 + irq, irq_stub_table[irq], 0, 0);
    }

    idtr.limit = (u16)(sizeof idt - 1);
    idtr.base = (u64)idt;
    __asm__ volatile("lidt %0" ::"m"(idtr));

    kprintf("idt: %u gates loaded, #DF on IST%u, syscall int 0x%x\n", (unsigned)IDT_ENTRIES,
            (unsigned)IST_DF, (unsigned)IDT_SYSCALL);
}

void idt_query(u64 *base, u16 *limit)
{
    struct idt_ptr current;

    __asm__ volatile("sidt %0" : "=m"(current));
    *base = current.base;
    *limit = current.limit;
}

u8 idt_gate_ist(unsigned vector)
{
    if (vector >= IDT_ENTRIES) {
        return 0;
    }
    return idt[vector].ist;
}
