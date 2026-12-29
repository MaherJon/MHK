/* 进程地址空间。
 *
 * 每个进程一张独立 PML4：
 *   - 0..1 GiB 恒等映射成 2 MiB 大页（内核镜像、页表、低内存都在这里，无 USER 位，
 *     ring3 访问会 #PF）；
 *   - 用户区间用 4 KiB 页单独映射（P|U），映射时把所在大页拆开。
 * 内核代码在用户空间里同样可见（恒等映射），所以系统调用/中断不需要切页表，
 * 只有"回到内核专用栈"时才切回内核的 PML4。
 */
#ifndef MHK_SPACE_H
#define MHK_SPACE_H

#include "types.h"

struct address_space {
    u64 pml4; /* PML4 的物理地址，可直接写 CR3 */
};

int space_create(struct address_space *space);
int space_map_user(struct address_space *space, u64 va, u64 phys, u64 flags);
void space_switch(struct address_space *space);

#endif
