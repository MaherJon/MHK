#include <stdarg.h>
#include "io.h"
#include "kprintf.h"
#include "panic.h"

void kpanic(const char *fmt, ...)
{
    va_list ap;

    kprintf("PANIC: ");
    va_start(ap, fmt);
    kvprintf(fmt, ap);
    va_end(ap);
    kprintf("\nsystem halted\n");

    halt_forever();
}
