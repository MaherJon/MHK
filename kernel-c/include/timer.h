/* 8254 可编程间隔定时器（PIT）通道 0。
 *
 * 只能做"心跳"用：固定 100 Hz 产生 IRQ0，用来驱动抢占式调度。
 * 除数在编译期算好（运行期做 64 位除法会拉进 __udivdi3，内核不链接 libgcc）。
 */
#ifndef MHK_TIMER_H
#define MHK_TIMER_H

#include "types.h"

#define TIMER_HZ 100

void timer_init(void);
unsigned long timer_ticks(void);
unsigned timer_hz(void);

/* 由 IRQ0 分发调用，不在别处使用。 */
void timer_tick(void);

#endif
