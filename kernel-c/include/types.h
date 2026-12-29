/* MHK C 内核的基础类型与通用宏。
 *
 * 目标固定为 x86_64 / LP64：unsigned long 就是 64 位，可以直接当地址类型用，
 * 这样地址、物理帧、页表项都用同一个类型，避免无谓的强转。
 */
#ifndef MHK_TYPES_H
#define MHK_TYPES_H

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long u64;
typedef signed int i32;
typedef signed long i64;

#define NULL ((void *)0)

#define PAGE_SIZE 4096UL

#define KiB(n) ((unsigned long)(n) * 1024UL)
#define MiB(n) ((unsigned long)(n) * 1024UL * 1024UL)

#define ALIGN_UP(v, a) (((v) + ((a) - 1UL)) & ~((a) - 1UL))
#define ALIGN_DOWN(v, a) ((v) & ~((a) - 1UL))

#define ARRAY_LEN(a) (sizeof(a) / sizeof((a)[0]))

#endif
