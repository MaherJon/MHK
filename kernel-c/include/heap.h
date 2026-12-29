/* 内核堆：bump 分配器，按需从 pmm 取帧并映射到固定虚拟区间。
 *
 * 这一阶段不需要回收（kfree 留到接上 slab 时再做），但地址必须是真实可访问
 * 的虚拟地址、且不能和恒等映射的内核镜像重叠，所以单独选在 1 GiB 以外的
 * 0x40000000 起。每次扩张一页，写透过 pmm 已经清零的帧，分配到的内存天然为 0。
 */
#ifndef MHK_HEAP_H
#define MHK_HEAP_H

#include "types.h"

#define HEAP_BASE 0x40000000UL

void heap_init(void);
void *kmalloc(unsigned long size);
void *kcalloc(unsigned long count, unsigned long size);
unsigned long heap_used(void);     /* 已分配字节数（含对齐空洞） */
unsigned long heap_reserved(void); /* 已映射到堆上的虚拟空间字节数 */

#endif
