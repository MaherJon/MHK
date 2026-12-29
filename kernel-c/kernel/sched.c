#include "sched.h"
#include "heap.h"
#include "kprintf.h"
#include "panic.h"
#include "kstring.h"

#define MAX_TASKS 8

/* 新任务初始 rflags：bit1 恒为 1，IF=1（任务一上手就允许被定时器打断） */
#define RFLAGS_INIT (0x202UL)

static struct task tasks[MAX_TASKS];
static int tasks_created;
static int running;
static unsigned long switches_total;
static int scheduling_on = 1;

void scheduler_init(void)
{
    memset(tasks, 0, sizeof tasks);

    tasks_created = 1;
    running = 0;
    switches_total = 0;

    tasks[0].name = "main";
    tasks[0].state = TASK_RUNNING;
    tasks[0].slice = TASK_SLICE;
    tasks[0].rsp = 0; /* 第一次被切走时才填 */
}

int task_create(const char *name, void (*entry)(void))
{
    if (tasks_created >= MAX_TASKS) {
        return -1;
    }
    void *stack = kmalloc(TASK_STACK_SIZE);
    if (stack == NULL) {
        return -1;
    }

    /* 预置"第一次被 switch_context 恢复"时的栈形状，从高地址往低处放：
     *   padding / rip / rbx / rbp / r12 / r13 / r14 / r15 / rflags
     * 共 9 个 8 字节，使 rflags 落在 sp%16==8 的位置 —— 这样 ret 进入
     * 入口函数时 rsp%16==8，符合 SysV ABI。 */
    u64 *sp = (u64 *)(((unsigned long)stack + TASK_STACK_SIZE) & ~0xFUL);
    *--sp = 0;                                /* 对齐填充 */
    *--sp = (u64)(unsigned long)entry;        /* ret 目标 */
    *--sp = 0;                                /* rbx */
    *--sp = 0;                                /* rbp */
    *--sp = 0;                                /* r12 */
    *--sp = 0;                                /* r13 */
    *--sp = 0;                                /* r14 */
    *--sp = 0;                                /* r15 */
    *--sp = RFLAGS_INIT;                      /* rflags（popfq） */

    struct task *task = &tasks[tasks_created];
    task->rsp = (u64)sp;
    task->name = name;
    task->switches = 0;
    task->state = TASK_READY;
    task->slice = TASK_SLICE;
    tasks_created++;
    return 0;
}

void schedule(void)
{
    if (tasks_created < 2) {
        return;
    }

    /* 环形找下一个非 DONE 的任务。刻意不用 % 取模：
     * 运行期 64 位取模会生成 __umoddi3，而内核不链接 libgcc。 */
    int next = -1;
    int index = running;
    for (int i = 0; i < tasks_created; i++) {
        index++;
        if (index == tasks_created) {
            index = 0;
        }
        if (tasks[index].state != TASK_DONE) {
            next = index;
            break;
        }
    }
    if (next < 0 || next == running) {
        return;
    }

    struct task *prev = &tasks[running];
    struct task *next_task = &tasks[next];

    prev->state = TASK_READY;
    next_task->state = TASK_RUNNING;
    next_task->slice = TASK_SLICE;
    next_task->switches++;
    switches_total++;
    running = next;

    switch_context(&prev->rsp, next_task->rsp);
    /* 切回来时继续从这里往下走，调用者（中断处理器）照常返回 */
}

void scheduler_tick(void)
{
    if (!scheduling_on) {
        return;
    }

    struct task *current = &tasks[running];

    if (current->slice > 0) {
        current->slice--;
    }
    if (current->slice == 0) {
        schedule();
    }
}

void scheduler_pause(void)
{
    scheduling_on = 0;
}

void scheduler_resume(void)
{
    scheduling_on = 1;
}

void task_exit(void)
{
    tasks[running].state = TASK_DONE;
    schedule();

    /* 所有任务都退出了就停在这里（中断仍可能在跑，但没有可切换的对象） */
    for (;;) {
        __asm__ volatile("hlt");
    }
}

struct task *task_current(void)
{
    return &tasks[running];
}

struct task *task_at(int index)
{
    if (index < 0 || index >= tasks_created) {
        return NULL;
    }
    return &tasks[index];
}

int task_count(void)
{
    return tasks_created;
}

unsigned long scheduler_switches(void)
{
    return switches_total;
}
