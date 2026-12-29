/* 内核格式化输出：全部走串口。
 *
 * 支持 %s %c %d %i %u %x %X %p %%、可选 '0' 填充与宽度（如 %08x）、
 * 'l' 长度修饰符（内核内部统一按 64 位处理）。
 * 刻意不依赖 libgcc：64 位十进制用移位加法实现除以 10，避免 __udivdi3。
 */
#ifndef MHK_KPRINTF_H
#define MHK_KPRINTF_H

#include <stdarg.h>

int kprintf(const char *fmt, ...);
int kvprintf(const char *fmt, va_list ap);

#endif
