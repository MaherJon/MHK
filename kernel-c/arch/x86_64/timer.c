#include "timer.h"
#include "io.h"
#include "kprintf.h"

#define PIT_CHANNEL0 0x40
#define PIT_COMMAND  0x43

/* 8254 的基准输入频率 */
#define PIT_BASE_HZ 1193182UL

/* 全常量表达式：四舍五入到最接近的整数除数（1193182/100 -> 11932） */
#define PIT_DIVISOR ((PIT_BASE_HZ + TIMER_HZ / 2) / TIMER_HZ)

static volatile unsigned long ticks;

void timer_init(void)
{
    unsigned short divisor = (unsigned short)PIT_DIVISOR;

    /* 命令字：通道0 | 先低字节后高字节 | 模式3 方波 | 二进制计数 */
    outb(PIT_COMMAND, 0x36);
    outb(PIT_CHANNEL0, (unsigned char)(divisor & 0xFF));
    outb(PIT_CHANNEL0, (unsigned char)(divisor >> 8));

    kprintf("timer: PIT %u Hz (divisor %u)\n", (unsigned)TIMER_HZ, (unsigned)divisor);
}

void timer_tick(void)
{
    ticks++;
}

unsigned long timer_ticks(void)
{
    return ticks;
}

unsigned timer_hz(void)
{
    return TIMER_HZ;
}
