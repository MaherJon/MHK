#include <stdarg.h>
#include "kprintf.h"
#include "serial.h"
#include "types.h"

struct out {
    int count;
};

static void put(struct out *o, char c)
{
    if (c == '\n') {
        serial_putc('\r');
    }
    serial_putc(c);
    o->count++;
}

static void put_str(struct out *o, const char *s)
{
    if (s == NULL) {
        s = "(null)";
    }
    while (*s != '\0') {
        put(o, *s++);
    }
}

static void put_pad(struct out *o, int n, char c)
{
    for (int i = 0; i < n; i++) {
        put(o, c);
    }
}

/* 64 位除以 10。
 * 直接写 v / 10 会让 gcc 生成 __udivdi3 调用，而内核不链接 libgcc；
 * 这里用「乘魔数取高半 + 右移」的常数除法，只用到一条 mul 指令。 */
static unsigned long div10(unsigned long v)
{
    unsigned __int128 prod = (unsigned __int128)v * 0xCCCCCCCCCCCCCCCDUL;
    return (unsigned long)(prod >> 67);
}

static int utoa(char *buf, unsigned long value, unsigned base, int upper)
{
    const char *digits = upper ? "0123456789ABCDEF" : "0123456789abcdef";
    char tmp[68];
    int n = 0;

    if (value == 0) {
        tmp[n++] = '0';
    }
    while (value != 0) {
        unsigned long q;
        unsigned long rem;
        if (base == 10) {
            q = div10(value);
            rem = value - q * 10;
        } else {
            q = value >> 4;
            rem = value & 0xFUL;
        }
        tmp[n++] = digits[rem];
        value = q;
    }

    for (int i = 0; i < n; i++) {
        buf[i] = tmp[n - 1 - i];
    }
    return n;
}

static void put_unsigned(struct out *o, unsigned long value, unsigned base, int upper,
                         int width, int zero_pad, int negative)
{
    char buf[72];
    int n = utoa(buf, value, base, upper);
    int prefix = negative ? 1 : 0;
    int pad = width - n - prefix;

    if (pad > 0 && !zero_pad) {
        put_pad(o, pad, ' ');
    }
    if (negative) {
        put(o, '-');
    }
    if (pad > 0 && zero_pad) {
        put_pad(o, pad, '0');
    }
    for (int i = 0; i < n; i++) {
        put(o, buf[i]);
    }
}

int kvprintf(const char *fmt, va_list ap)
{
    struct out o = {0};

    while (*fmt != '\0') {
        if (*fmt != '%') {
            put(&o, *fmt++);
            continue;
        }
        fmt++;

        int zero_pad = 0;
        while (*fmt == '0' || *fmt == '-' || *fmt == ' ') {
            if (*fmt == '0') {
                zero_pad = 1;
            }
            fmt++;
        }

        int width = 0;
        while (*fmt >= '0' && *fmt <= '9') {
            width = width * 10 + (*fmt - '0');
            fmt++;
        }

        int is_long = 0;
        while (*fmt == 'l' || *fmt == 'z') {
            is_long = 1;
            fmt++;
        }

        char conv = *fmt;
        if (conv == '\0') {
            break;
        }
        fmt++;

        switch (conv) {
        case '%':
            put(&o, '%');
            break;
        case 'c':
            put(&o, (char)va_arg(ap, int));
            break;
        case 's':
            put_str(&o, va_arg(ap, const char *));
            break;
        case 'd':
        case 'i': {
            long v = is_long ? va_arg(ap, long) : (long)va_arg(ap, int);
            int negative = v < 0;
            unsigned long mag = negative ? (unsigned long)(-v) : (unsigned long)v;
            put_unsigned(&o, mag, 10, 0, width, zero_pad, negative);
            break;
        }
        case 'u': {
            unsigned long v =
                is_long ? va_arg(ap, unsigned long) : (unsigned long)va_arg(ap, unsigned int);
            put_unsigned(&o, v, 10, 0, width, zero_pad, 0);
            break;
        }
        case 'x':
        case 'X': {
            unsigned long v =
                is_long ? va_arg(ap, unsigned long) : (unsigned long)va_arg(ap, unsigned int);
            put_unsigned(&o, v, 16, conv == 'X', width, zero_pad, 0);
            break;
        }
        case 'p': {
            unsigned long v = (unsigned long)va_arg(ap, void *);
            put(&o, '0');
            put(&o, 'x');
            put_unsigned(&o, v, 16, 0, width, 1, 0);
            break;
        }
        default:
            put(&o, '%');
            put(&o, conv);
            break;
        }
    }

    return o.count;
}

int kprintf(const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    int n = kvprintf(fmt, ap);
    va_end(ap);
    return n;
}
