#include "heap.h"
#include "kstring.h"
#include "paging.h"
#include "pmm.h"

#define HEAP_MAX MiB(16)

static unsigned long heap_brk; /* 下一个空闲字节 */
static unsigned long heap_end; /* 已映射到的上界 */

static int heap_grow(unsigned long target)
{
    if (target - HEAP_BASE > HEAP_MAX) {
        return -1;
    }
    while (heap_end < target) {
        unsigned long frame = pmm_alloc_frame();
        if (frame == 0) {
            return -1;
        }
        if (paging_map(paging_root(), heap_end, frame, PTE_PRESENT | PTE_WRITE) != 0) {
            pmm_free_frame(frame);
            return -1;
        }
        heap_end += PAGE_SIZE;
    }
    return 0;
}

void heap_init(void)
{
    heap_brk = HEAP_BASE;
    heap_end = HEAP_BASE;
}

void *kmalloc(unsigned long size)
{
    if (size == 0) {
        return NULL;
    }
    unsigned long start = ALIGN_UP(heap_brk, 16);
    unsigned long end = start + size;
    if (end < start) {
        return NULL; /* 溢出 */
    }
    if (heap_grow(end) != 0) {
        return NULL;
    }
    heap_brk = end;
    return (void *)start;
}

void *kcalloc(unsigned long count, unsigned long size)
{
    /* 用 128 位乘法判溢出：64 位除法会拉进 __udivdi3，而内核不链接 libgcc。 */
    unsigned __int128 total = (unsigned __int128)count * size;
    if (total > 0xFFFFFFFFFFFFFFFFUL) {
        return NULL;
    }
    /* 新映射的帧已被 pmm 清零；跨页时前面可能有旧数据，这里显式清零更稳。 */
    void *p = kmalloc((unsigned long)total);
    if (p != NULL) {
        memset(p, 0, (unsigned long)total);
    }
    return p;
}

unsigned long heap_used(void)
{
    return heap_brk - HEAP_BASE;
}

unsigned long heap_reserved(void)
{
    return heap_end - HEAP_BASE;
}
