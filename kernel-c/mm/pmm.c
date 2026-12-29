#include "pmm.h"
#include "kprintf.h"
#include "kstring.h"
#include "multiboot.h"

/* 引导加载器只在大页里恒等映射了前 1 GiB，pmm 也就只管这一段。 */
#define PMM_LIMIT MiB(1024)
#define PMM_MAX_FRAMES (PMM_LIMIT / PAGE_SIZE)

extern char __kernel_end[];

static u8 avail_bitmap[PMM_MAX_FRAMES / 8];
static u8 used_bitmap[PMM_MAX_FRAMES / 8];

static unsigned long frame_count;   /* 管理范围上界（帧数） */
static unsigned long usable_frames; /* 可用区间内的帧数 */
static unsigned long free_frames;
static unsigned long search_hint;

static int bit_test(const u8 *map, unsigned long i)
{
    return (map[i >> 3] >> (i & 7)) & 1;
}

static void bit_set(u8 *map, unsigned long i)
{
    map[i >> 3] |= (u8)(1u << (i & 7));
}

static void bit_clear(u8 *map, unsigned long i)
{
    map[i >> 3] &= (u8)~(1u << (i & 7));
}

/* 把一段物理区间标成「启动器说可用」，并暂时置为空闲。 */
static void release_range(unsigned long start, unsigned long stop)
{
    unsigned long begin = ALIGN_UP(start, PAGE_SIZE);
    unsigned long end = ALIGN_DOWN(stop, PAGE_SIZE);

    if (end > frame_count * PAGE_SIZE) {
        end = frame_count * PAGE_SIZE;
    }
    for (unsigned long addr = begin; addr < end; addr += PAGE_SIZE) {
        unsigned long i = addr / PAGE_SIZE;
        if (bit_test(avail_bitmap, i)) {
            continue;
        }
        bit_set(avail_bitmap, i);
        bit_clear(used_bitmap, i);
        usable_frames++;
        free_frames++;
    }
}

/* 预留：内核镜像、引导数据等，之后永远不会被分配出去。 */
static void reserve_range(unsigned long start, unsigned long stop)
{
    unsigned long begin = ALIGN_DOWN(start, PAGE_SIZE);
    unsigned long end = ALIGN_UP(stop, PAGE_SIZE);

    if (end > frame_count * PAGE_SIZE) {
        end = frame_count * PAGE_SIZE;
    }
    for (unsigned long addr = begin; addr < end; addr += PAGE_SIZE) {
        unsigned long i = addr / PAGE_SIZE;
        if (!bit_test(used_bitmap, i)) {
            bit_set(used_bitmap, i);
            free_frames--;
        }
    }
}

void pmm_init(u64 mb_info_phys)
{
    memset(avail_bitmap, 0, sizeof avail_bitmap);
    memset(used_bitmap, 0xFF, sizeof used_bitmap);
    frame_count = 0;
    usable_frames = 0;
    free_frames = 0;
    search_hint = 0;

    const struct mb_info *info = (const struct mb_info *)(unsigned long)mb_info_phys;
    int have_mmap = mb_info_phys != 0 && (info->flags & MB_FLAG_MMAP) != 0 && info->mmap_length != 0;

    if (have_mmap) {
        unsigned long cursor = info->mmap_addr;
        unsigned long mmap_end = info->mmap_addr + info->mmap_length;
        unsigned long highest = 0;

        /* 第一趟只算管理范围上界 */
        while (cursor + sizeof(struct mb_mmap_entry) <= mmap_end) {
            const struct mb_mmap_entry *e = (const struct mb_mmap_entry *)(unsigned long)cursor;
            if (e->type == MB_MEM_AVAILABLE) {
                unsigned long stop = (unsigned long)(e->addr + e->len);
                if (stop > highest) {
                    highest = stop;
                }
            }
            cursor += (unsigned long)e->size + 4; /* size 字段自身不计入 size */
        }

        if (highest > PMM_LIMIT) {
            highest = PMM_LIMIT;
        }
        frame_count = highest / PAGE_SIZE;
        if (frame_count > PMM_MAX_FRAMES) {
            frame_count = PMM_MAX_FRAMES;
        }

        /* 第二趟才释放：此时才知道哪些帧在管理范围内 */
        cursor = info->mmap_addr;
        while (cursor + sizeof(struct mb_mmap_entry) <= mmap_end) {
            const struct mb_mmap_entry *e = (const struct mb_mmap_entry *)(unsigned long)cursor;
            if (e->type == MB_MEM_AVAILABLE) {
                release_range((unsigned long)e->addr, (unsigned long)(e->addr + e->len));
            }
            cursor += (unsigned long)e->size + 4;
        }
    } else if (mb_info_phys != 0 && (info->flags & MB_FLAG_MEM) != 0) {
        /* 没有内存图时退化：mem_lower 从 1 MiB 往下，mem_upper 从 1 MiB 往上 */
        unsigned long upper_end = MiB(1) + KiB(info->mem_upper);
        if (upper_end > PMM_LIMIT) {
            upper_end = PMM_LIMIT;
        }
        frame_count = upper_end / PAGE_SIZE;
        release_range(PAGE_SIZE, KiB(info->mem_lower));
        release_range(MiB(1), upper_end);
    } else {
        kprintf("pmm: no memory information from bootloader\n");
        return;
    }

    /* 0 起的低端内存 + 32 位加载器 + 64 位内核镜像全部预留 */
    reserve_range(0, ALIGN_UP((unsigned long)__kernel_end, PAGE_SIZE));

    if (mb_info_phys != 0) {
        reserve_range((unsigned long)mb_info_phys,
                      (unsigned long)mb_info_phys + sizeof(struct mb_info));
        if (have_mmap) {
            reserve_range((unsigned long)info->mmap_addr,
                          (unsigned long)info->mmap_addr + info->mmap_length);
        }
    }

    kprintf("pmm: %lu MiB usable, %lu MiB free, %lu frames managed\n",
            (usable_frames * PAGE_SIZE) >> 20, (free_frames * PAGE_SIZE) >> 20, frame_count);
}

unsigned long pmm_alloc_frame(void)
{
    if (free_frames == 0) {
        return 0;
    }
    for (unsigned long i = search_hint; i < frame_count; i++) {
        if (bit_test(used_bitmap, i)) {
            continue;
        }
        bit_set(used_bitmap, i);
        free_frames--;
        search_hint = i + 1;

        unsigned long phys = i * PAGE_SIZE;
        /* 恒等映射下物理帧可直接访问，新帧一律清零（页表/堆都依赖这一点） */
        memset((void *)phys, 0, PAGE_SIZE);
        return phys;
    }
    return 0;
}

void pmm_free_frame(unsigned long phys)
{
    if ((phys & (PAGE_SIZE - 1)) != 0) {
        return;
    }
    unsigned long i = phys / PAGE_SIZE;
    if (i >= frame_count || !bit_test(avail_bitmap, i) || !bit_test(used_bitmap, i)) {
        return; /* 非法地址，或本来就不可用/已空闲 */
    }
    bit_clear(used_bitmap, i);
    free_frames++;
    if (i < search_hint) {
        search_hint = i;
    }
}

int pmm_frame_is_free(unsigned long phys)
{
    if ((phys & (PAGE_SIZE - 1)) != 0) {
        return 0;
    }
    unsigned long i = phys / PAGE_SIZE;
    if (i >= frame_count) {
        return 0;
    }
    return !bit_test(used_bitmap, i);
}

struct pmm_stats pmm_stats(void)
{
    struct pmm_stats stats;
    stats.total = usable_frames;
    stats.free = free_frames;
    stats.used = usable_frames - free_frames;
    return stats;
}
