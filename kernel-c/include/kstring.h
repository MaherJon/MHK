/* 最小 C 运行时：内核里没有 libc，链接时也不能引入 libgcc。
 * 只用这几个函数，签名与标准库一致，gcc 生成的内建调用可以直接链上。
 */
#ifndef MHK_KSTRING_H
#define MHK_KSTRING_H

#include <stddef.h>

void *memset(void *dst, int value, size_t n);
void *memcpy(void *dst, const void *src, size_t n);
void *memmove(void *dst, const void *src, size_t n);
int memcmp(const void *a, const void *b, size_t n);
size_t strlen(const char *s);
int strcmp(const char *a, const char *b);

#endif
