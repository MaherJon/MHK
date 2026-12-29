/* 物理帧分配器：以 4 KiB 帧为单位管理内存。
 *
 * 数据来源是 Multiboot 的内存图（mmap）。管理范围被限制在恒等映射以内
 * （0..1 GiB）——引导加载器只建了这一段映射，超出部分的物理地址无法访问。
 * 两张位图分别记录「该帧属于启动器给的可用区间」和「该帧已被占用」，
 * 这样 free 时能区分「从未可用/被内核预留」与「正常分配」。
 */
#ifndef MHK_PMM_H
#define MHK_PMM_H

#include "types.h"

struct pmm_stats {
    unsigned long total; /* 可用区间内的帧总数（不含内核预留） */
    unsigned long used;
    unsigned long free;
};

void pmm_init(u64 mb_info_phys);
unsigned long pmm_alloc_frame(void); /* 返回物理地址；0 表示失败（0 号帧永远不会分配） */
void pmm_free_frame(unsigned long phys);
int pmm_frame_is_free(unsigned long phys);
struct pmm_stats pmm_stats(void);

#endif
