/* Multiboot1 信息结构（只声明当前阶段真正要用到的字段）。
 *
 * 注意字段全部是 32 位：Multiboot1 是 32 位 ABI，用 unsigned long 读会把
 * 后续字段的偏移全部读错（第一版就打出过 0x8000ffff0001fb80 这种垃圾）。
 */
#ifndef MHK_MULTIBOOT_H
#define MHK_MULTIBOOT_H

#include "types.h"

#define MULTIBOOT_BOOTLOADER_MAGIC 0x2BADB002u

#define MB_FLAG_MEM  (1u << 0) /* mem_lower/mem_upper 有效 */
#define MB_FLAG_MMAP (1u << 6) /* mmap_addr/mmap_length 有效 */

#define MB_MEM_AVAILABLE 1u

struct mb_mmap_entry {
    u32 size; /* 本条目除 size 自身之外的字节数 */
    u64 addr;
    u64 len;
    u32 type; /* 1 = 可用内存 */
} __attribute__((packed));

struct mb_info {
    u32 flags;
    u32 mem_lower; /* KiB，1 MiB 以下可用内存 */
    u32 mem_upper; /* KiB，1 MiB 以上可用内存 */
    u32 boot_device;
    u32 cmdline;
    u32 mods_count;
    u32 mods_addr;
    u32 syms[4];
    u32 mmap_length;
    u32 mmap_addr;
    /* 后面还有 drives / boot_loader_name / 帧缓冲等字段，本阶段用不到 */
} __attribute__((packed));

#endif
