#include "paging.h"
#include "pmm.h"

#define PTE_ADDR_MASK 0x000FFFFFFFFFF000UL
#define PTE_FLAGS_MASK                                              \
    (PTE_PRESENT | PTE_WRITE | PTE_USER | PTE_PWT | PTE_PCD | PTE_ACCESSED | \
     PTE_DIRTY | PTE_GLOBAL | PTE_NX)

#define PML4_INDEX(v) (unsigned)(((v) >> 39) & 0x1FF)
#define PDPT_INDEX(v) (unsigned)(((v) >> 30) & 0x1FF)
#define PD_INDEX(v) (unsigned)(((v) >> 21) & 0x1FF)
#define PT_INDEX(v) (unsigned)(((v) >> 12) & 0x1FF)

#define HUGE_2M_SIZE (2UL * 1024UL * 1024UL)

static u64 kernel_root;

static u64 *table_at(u64 phys)
{
    return (u64 *)phys;
}

static void flush_all(void)
{
    u64 cr3;

    __asm__ volatile("mov %%cr3, %0" : "=r"(cr3));
    __asm__ volatile("mov %0, %%cr3" ::"r"(cr3) : "memory");
}

void paging_init(u64 root_phys)
{
    kernel_root = root_phys;
}

u64 paging_root(void)
{
    return kernel_root;
}

void paging_flush_page(u64 virt)
{
    __asm__ volatile("invlpg (%0)" ::"r"(virt) : "memory");
}

/* 取下一级表；不存在时按需要新建。
 * 已有条目要补 USER 位：用户映射要求整条路径（PML4/PDPT/PD）都带 U，
 * 否则 ring3 访问会在中间层被拒。 */
static u64 *next_table(u64 *parent, unsigned index, int create, u64 flags)
{
    if ((parent[index] & PTE_PRESENT) == 0) {
        if (!create) {
            return NULL;
        }
        u64 frame = pmm_alloc_frame();
        if (frame == 0) {
            return NULL;
        }
        parent[index] = frame | PTE_PRESENT | PTE_WRITE | (flags & PTE_USER);
        return table_at(frame);
    }
    if ((flags & PTE_USER) != 0 && (parent[index] & PTE_USER) == 0) {
        parent[index] |= PTE_USER;
    }
    return table_at(parent[index] & PTE_ADDR_MASK);
}

int paging_split_huge(u64 root, u64 virt)
{
    u64 *pml4 = table_at(root);
    u64 entry = pml4[PML4_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return -1;
    }
    u64 *pdpt = table_at(entry & PTE_ADDR_MASK);
    entry = pdpt[PDPT_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return -1;
    }
    if ((entry & PTE_PSE) != 0) {
        return -1; /* 1 GiB 页：本阶段不会出现，真遇到就明确失败 */
    }
    u64 *pd = table_at(entry & PTE_ADDR_MASK);
    unsigned index = PD_INDEX(virt);
    entry = pd[index];
    if ((entry & PTE_PRESENT) == 0) {
        return -1;
    }
    if ((entry & PTE_PSE) == 0) {
        return 0; /* 已经是 4 KiB 粒度 */
    }

    u64 frame = pmm_alloc_frame();
    if (frame == 0) {
        return -1;
    }
    u64 *pt = table_at(frame);
    u64 base = entry & PTE_ADDR_MASK & ~(HUGE_2M_SIZE - 1);
    u64 page_flags = entry & (PTE_PRESENT | PTE_WRITE | PTE_USER | PTE_PWT | PTE_PCD | PTE_GLOBAL | PTE_NX);

    for (unsigned i = 0; i < 512; i++) {
        pt[i] = (base + (u64)i * PAGE_SIZE) | page_flags;
    }
    pd[index] = frame | (entry & (PTE_WRITE | PTE_USER | PTE_PWT | PTE_PCD)) | PTE_PRESENT;

    /* 拆大页会一次性改动 2 MiB 范围，逐页 invlpg 不划算，直接刷整个 TLB */
    flush_all();
    return 0;
}

int paging_map(u64 root, u64 virt, u64 phys, u64 flags)
{
    if ((virt & (PAGE_SIZE - 1)) != 0 || (phys & (PAGE_SIZE - 1)) != 0) {
        return -1;
    }

    u64 *pml4 = table_at(root);
    u64 *pdpt = next_table(pml4, PML4_INDEX(virt), 1, flags);
    if (pdpt == NULL) {
        return -1;
    }
    u64 *pd = next_table(pdpt, PDPT_INDEX(virt), 1, flags);
    if (pd == NULL) {
        return -1;
    }

    unsigned pd_index = PD_INDEX(virt);
    if ((pd[pd_index] & PTE_PRESENT) != 0 && (pd[pd_index] & PTE_PSE) != 0) {
        if (paging_split_huge(root, virt) != 0) {
            return -1;
        }
    }

    u64 *pt = next_table(pd, pd_index, 1, flags);
    if (pt == NULL) {
        return -1;
    }
    pt[PT_INDEX(virt)] = (phys & PTE_ADDR_MASK) | (flags & PTE_FLAGS_MASK) | PTE_PRESENT;
    paging_flush_page(virt);
    return 0;
}

int paging_unmap(u64 root, u64 virt)
{
    u64 *pml4 = table_at(root);
    u64 entry = pml4[PML4_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return -1;
    }
    u64 *pdpt = table_at(entry & PTE_ADDR_MASK);
    entry = pdpt[PDPT_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0 || (entry & PTE_PSE) != 0) {
        return -1;
    }
    u64 *pd = table_at(entry & PTE_ADDR_MASK);
    unsigned pd_index = PD_INDEX(virt);
    if ((pd[pd_index] & PTE_PRESENT) != 0 && (pd[pd_index] & PTE_PSE) != 0) {
        if (paging_split_huge(root, virt) != 0) {
            return -1;
        }
    }
    entry = pd[pd_index];
    if ((entry & PTE_PRESENT) == 0) {
        return -1;
    }
    u64 *pt = table_at(entry & PTE_ADDR_MASK);
    pt[PT_INDEX(virt)] &= ~PTE_PRESENT;
    paging_flush_page(virt);
    return 0;
}

u64 paging_translate(u64 root, u64 virt)
{
    u64 *pml4 = table_at(root);
    u64 entry = pml4[PML4_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return 0;
    }

    u64 *pdpt = table_at(entry & PTE_ADDR_MASK);
    entry = pdpt[PDPT_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return 0;
    }
    if ((entry & PTE_PSE) != 0) {
        return (entry & PTE_ADDR_MASK & ~(MiB(1) - 1)) + (virt & (MiB(1) - 1));
    }

    u64 *pd = table_at(entry & PTE_ADDR_MASK);
    entry = pd[PD_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return 0;
    }
    if ((entry & PTE_PSE) != 0) {
        return (entry & PTE_ADDR_MASK & ~(HUGE_2M_SIZE - 1)) + (virt & (HUGE_2M_SIZE - 1));
    }

    u64 *pt = table_at(entry & PTE_ADDR_MASK);
    entry = pt[PT_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return 0;
    }
    return (entry & PTE_ADDR_MASK) + (virt & (PAGE_SIZE - 1));
}

int paging_is_huge(u64 root, u64 virt)
{
    u64 *pml4 = table_at(root);
    u64 entry = pml4[PML4_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return 0;
    }
    u64 *pdpt = table_at(entry & PTE_ADDR_MASK);
    entry = pdpt[PDPT_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return 0;
    }
    if ((entry & PTE_PSE) != 0) {
        return 1;
    }
    u64 *pd = table_at(entry & PTE_ADDR_MASK);
    entry = pd[PD_INDEX(virt)];
    if ((entry & PTE_PRESENT) == 0) {
        return 0;
    }
    return (entry & PTE_PSE) != 0;
}
