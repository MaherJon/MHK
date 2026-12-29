/* 异常/中断分发。
 *
 * boot/isr.S 把 CPU 压的 rip/cs/rflags 和软件压的寄存器整理成一个 trap_frame，
 * 这里按向量号处理：自检用的 int3 / int 0x80 只计数返回，
 * #PF 可以在自检里"现场修好"后 iret 重试，其余异常一律打印现场并 panic。
 */
#ifndef MHK_TRAP_H
#define MHK_TRAP_H

#include "types.h"

/* 与 boot/isr.S 的压栈顺序严格对应（地址从低到高）。 */
struct trap_frame {
    u64 r15;
    u64 r14;
    u64 r13;
    u64 r12;
    u64 r11;
    u64 r10;
    u64 r9;
    u64 r8;
    u64 rdi;
    u64 rsi;
    u64 rbp;
    u64 rbx;
    u64 rdx;
    u64 rcx;
    u64 rax;
    u64 vector;
    u64 error;
    u64 rip;
    u64 cs;
    u64 rflags;
    u64 rsp; /* 只有跨特权级压栈时有效 */
    u64 ss;
} __attribute__((packed));

void trap_dispatch(struct trap_frame *frame);

/* 自检用：声明"下一次 #PF 由我修好"，handler 会映射给定物理帧后重试指令。 */
void trap_expect_page_fault(u64 frame_phys);

unsigned long trap_breakpoint_count(void);
unsigned long trap_softint_count(void);
unsigned long trap_page_fault_count(void);

#endif
