/* 端口、控制寄存器与 MSR 访问：C 内核里所有裸硬件的唯一入口。 */
#ifndef MHK_IO_H
#define MHK_IO_H

#include "types.h"

static inline void outb(unsigned short port, unsigned char value)
{
    __asm__ volatile("outb %0, %1" ::"a"(value), "Nd"(port));
}

static inline unsigned char inb(unsigned short port)
{
    unsigned char value;
    __asm__ volatile("inb %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

static inline void outl(unsigned short port, unsigned int value)
{
    __asm__ volatile("outl %0, %1" ::"a"(value), "Nd"(port));
}

static inline unsigned int inl(unsigned short port)
{
    unsigned int value;
    __asm__ volatile("inl %1, %0" : "=a"(value) : "Nd"(port));
    return value;
}

/* 对 0x80 端口的空写：老式 PIC 等芯片需要一点间隔才能接受下一条命令。 */
static inline void io_wait(void)
{
    outb(0x80, 0);
}

static inline void wrmsr(unsigned int msr, unsigned long long value)
{
    __asm__ volatile("wrmsr" ::"c"(msr), "a"((unsigned int)value),
                     "d"((unsigned int)(value >> 32)));
}

static inline u64 read_cr2(void)
{
    u64 value;
    __asm__ volatile("mov %%cr2, %0" : "=r"(value));
    return value;
}

static inline u64 read_cr3(void)
{
    u64 value;
    __asm__ volatile("mov %%cr3, %0" : "=r"(value));
    return value;
}

static inline void write_cr3(u64 value)
{
    __asm__ volatile("mov %0, %%cr3" ::"r"(value) : "memory");
}

static inline u16 read_cs(void)
{
    u16 value;
    __asm__ volatile("mov %%cs, %0" : "=r"(value));
    return value;
}

static inline u16 read_ss(void)
{
    u16 value;
    __asm__ volatile("mov %%ss, %0" : "=r"(value));
    return value;
}

/* str：读任务寄存器（TSS 选择子），用来验证 ltr 确实生效。 */
static inline u16 read_tr(void)
{
    u16 value;
    __asm__ volatile("str %0" : "=r"(value));
    return value;
}

static inline void interrupts_disable(void)
{
    __asm__ volatile("cli" ::: "memory");
}

static inline void interrupts_enable(void)
{
    __asm__ volatile("sti" ::: "memory");
}

static inline __attribute__((noreturn)) void halt_forever(void)
{
    for (;;) {
        __asm__ volatile("cli; hlt");
    }
}

#endif

