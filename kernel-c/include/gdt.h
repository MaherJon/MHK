/* 全局描述符表（64 位）。
 *
 * 引导器里那份 GDT 只够跳到长模式，这里换成内核自己的：
 *   - 内核代码/数据段（0x08 / 0x10），与引导器布局保持一致，IDT 选择子不用改；
 *   - 用户代码/数据段（0x18 / 0x20），DPL=3，留给后面的进程；
 *   - 64 位 TSS（0x28），提供 ring3 → ring0 的 rsp0 和 #DF 的 IST 栈。
 * 双故障必须有自己的栈，否则栈本身坏了就会三重故障直接复位，什么信息都留不下。
 */
#ifndef MHK_GDT_H
#define MHK_GDT_H

#include "types.h"

#define GDT_KERNEL_CODE 0x08
#define GDT_KERNEL_DATA 0x10
#define GDT_USER_CODE   0x18
#define GDT_USER_DATA   0x20
#define GDT_TSS         0x28

void gdt_init(void);

/* 读回 GDTR，供自检确认真的换成了内核的 GDT。 */
void gdt_query(u64 *base, u16 *limit);

/* IST 栈顶（index 0 = IST1），0 表示没设置。 */
u64 gdt_ist_top(unsigned index);

/* rsp0 栈顶：ring3 → ring0 时 CPU 用的栈。
 * 用户地址空间访问不到内核堆，所以进入 ring3 前的 iret 帧也搭在这块栈上。 */
u64 gdt_rsp0_stack_top(void);

#endif
