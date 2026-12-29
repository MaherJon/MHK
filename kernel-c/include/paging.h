/* 页表操作（4 KiB 粒度）。
 *
 * 引导加载器只建了 1 GiB 的 2 MiB 大页恒等映射，之后内核需要：
 *   - 在已有大页上叠加 4 KiB 映射（延伸内存、映射内核堆）→ 必须先把大页拆开；
 *   - 查询某个虚拟地址对应的物理地址（自检、后续 copy_to/from_user 都要用）。
 * 所有页表都通过恒等映射直接访问，新页表帧由 pmm 提供且已清零。
 */
#ifndef MHK_PAGING_H
#define MHK_PAGING_H

#include "types.h"

#define PTE_PRESENT  (1UL << 0)
#define PTE_WRITE    (1UL << 1)
#define PTE_USER     (1UL << 2)
#define PTE_PWT      (1UL << 3)
#define PTE_PCD      (1UL << 4)
#define PTE_ACCESSED (1UL << 5)
#define PTE_DIRTY    (1UL << 6)
#define PTE_PSE      (1UL << 7) /* 大页（PD 项 = 2 MiB，PDPT 项 = 1 GiB） */
#define PTE_GLOBAL   (1UL << 8)
#define PTE_NX       (1UL << 63)

void paging_init(u64 root_phys);
u64 paging_root(void);

/* 建立 4 KiB 映射（中间层缺失时自动补表；遇到大页会自动拆分）。 */
int paging_map(u64 root, u64 virt, u64 phys, u64 flags);
int paging_unmap(u64 root, u64 virt);

/* 把 virt 所在的 2 MiB 大页拆成 512 个 4 KiB 页。返回 0 表示已拆或本来就不是大页。 */
int paging_split_huge(u64 root, u64 virt);

/* 返回物理地址；0 表示未映射（0 号帧永远不分配，因此可安全用作哨兵）。 */
u64 paging_translate(u64 root, u64 virt);
int paging_is_huge(u64 root, u64 virt);

void paging_flush_page(u64 virt);

#endif
