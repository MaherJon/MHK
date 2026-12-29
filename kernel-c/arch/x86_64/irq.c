#include "irq.h"
#include "pic.h"
#include "sched.h"
#include "timer.h"

void irq_dispatch(unsigned irq)
{
    /* 先应答再处理：处理过程里可能切换任务，
     * 不能让 PIC 停在 in-service 状态挡住后续中断。 */
    pic_eoi(irq);

    switch (irq) {
    case 0: /* PIT：心跳 + 抢占 */
        timer_tick();
        scheduler_tick();
        break;
    default:
        break;
    }
}
