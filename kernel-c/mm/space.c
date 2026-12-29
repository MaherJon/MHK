#include "space.h"
#include "io.h"
#include "paging.h"
#include "pmm.h"

#define IDENTITY_LIMIT MiB(1024)
#define HUGE_2M        (2UL * 1024UL * 1024UL)

int space_create(struct address_space *space)
{
    unsigned long pml4 = pmm_alloc_frame();
    unsigned long pdpt = pmm_alloc_frame();
    unsigned long pd = pmm_alloc_frame();
    if (pml4 == 0 || pdpt == 0 || pd == 0) {
        return -1;
    }

    /* pmm 分配的帧已清零 */
    u64 *pml4_entry = (u64 *)pml4;
    u64 *pdpt_entry = (u64 *)pdpt;
    u64 *pd_entry = (u64 *)pd;

    /* 前 1 GiB 全部恒等映射成大页，与引导器一致（内核因此可在任意 CR3 下执行） */
    for (unsigned long index = 0; index < IDENTITY_LIMIT / HUGE_2M; index++) {
        pd_entry[index] = (index * HUGE_2M) | PTE_PRESENT | PTE_WRITE | PTE_PSE;
    }
    pdpt_entry[0] = pd | PTE_PRESENT | PTE_WRITE;
    pml4_entry[0] = pdpt | PTE_PRESENT | PTE_WRITE;

    space->pml4 = pml4;
    return 0;
}

int space_map_user(struct address_space *space, u64 va, u64 phys, u64 flags)
{
    return paging_map(space->pml4, va, phys, flags | PTE_USER);
}

void space_switch(struct address_space *space)
{
    write_cr3(space->pml4);
}
