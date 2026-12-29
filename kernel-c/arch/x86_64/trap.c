#include "trap.h"
#include "io.h"
#include "irq.h"
#include "kprintf.h"
#include "paging.h"
#include "panic.h"
#include "syscall.h"

#define VEC_BREAKPOINT 3
#define VEC_GENERAL_PROTECTION 13
#define VEC_PAGE_FAULT 14
#define VEC_DOUBLE_FAULT 8
#define VEC_SYSCALL 0x80

static const char *const exception_names[32] = {
    "divide error",
    "debug",
    "non-maskable interrupt",
    "breakpoint",
    "overflow",
    "bound range exceeded",
    "invalid opcode",
    "device not available",
    "double fault",
    "coprocessor segment overrun",
    "invalid TSS",
    "segment not present",
    "stack-segment fault",
    "general protection",
    "page fault",
    "reserved",
    "x87 floating-point",
    "alignment check",
    "machine check",
    "SIMD floating-point",
    "virtualization",
    "control protection",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "hypervisor injection",
    "VMM communication",
    "security",
    "reserved",
};

static volatile unsigned long breakpoints;
static volatile unsigned long softints;
static volatile unsigned long page_faults;

/* 自检用的"下次 #PF 我来修"：帧号 + 是否已武装 */
static volatile int pf_recover_armed;
static u64 pf_recover_frame;

void trap_expect_page_fault(u64 frame_phys)
{
    pf_recover_frame = frame_phys;
    pf_recover_armed = 1;
}

unsigned long trap_breakpoint_count(void)
{
    return breakpoints;
}

unsigned long trap_softint_count(void)
{
    return softints;
}

unsigned long trap_page_fault_count(void)
{
    return page_faults;
}

/* #PF 错误码的常见位：0=P 缺页/保护违例，1=W 写，2=U 用户态，3=RSVD，4=ID */
static const char *page_fault_access(u64 error)
{
    return (error & 0x2UL) != 0 ? "write" : "read";
}

void trap_dispatch(struct trap_frame *frame)
{
    unsigned vector = (unsigned)frame->vector;

    /* 向量 32..47 是 PIC 重映射后的 IRQ0..15，交给硬件中断分发 */
    if (vector >= 32 && vector < 32 + 16) {
        irq_dispatch(vector - 32);
        return;
    }

    switch (vector) {
    case VEC_BREAKPOINT:
        breakpoints++;
        return;

    case VEC_SYSCALL:
        softints++;
        syscall_dispatch(frame);
        return;

    case VEC_PAGE_FAULT: {
        page_faults++;
        u64 cr2 = read_cr2();
        if (pf_recover_armed) {
            pf_recover_armed = 0;
            u64 page = cr2 & ~(PAGE_SIZE - 1);
            if (paging_map(paging_root(), page, pf_recover_frame, PTE_PRESENT | PTE_WRITE) == 0) {
                kprintf("trap: #PF at %p (%s) repaired, retrying\n", (void *)cr2,
                        page_fault_access(frame->error));
                return; /* iret 回到出错指令重试 */
            }
        }
        kpanic("#PF at %p (%s) error=0x%lx ip=%p", (void *)cr2, page_fault_access(frame->error),
               frame->error, (void *)frame->rip);
    }

    case VEC_GENERAL_PROTECTION:
        kpanic("#GP error=0x%lx ip=%p cs=0x%lx", frame->error, (void *)frame->rip, frame->cs);

    case VEC_DOUBLE_FAULT:
        kpanic("#DF error=0x%lx ip=%p", frame->error, (void *)frame->rip);

    default:
        break;
    }

    if (vector < 32) {
        kpanic("exception %u (#%s) error=0x%lx ip=%p", vector, exception_names[vector],
               frame->error, (void *)frame->rip);
    }
    kpanic("interrupt vector %u has no handler", vector);
}
