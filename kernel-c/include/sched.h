/* 内核任务与抢占式调度。
 *
 * 这一阶段只有 ring0 内核线程：每个任务一条 16 KiB 的内核栈，
 * 上下文（callee-saved 寄存器 + rflags + 返回地址）就压在栈上，
 * 由 switch_context 换栈完成切换。抢占由 PIT 中断驱动：
 * IRQ0 -> scheduler_tick() -> 时间片用尽 -> schedule() -> switch_context。
 */
#ifndef MHK_SCHED_H
#define MHK_SCHED_H

#include "types.h"

#define TASK_STACK_SIZE KiB(16)
#define TASK_SLICE      5 /* 每次获得 5 个 tick 的时间片（100 Hz 下 50 ms） */

enum task_state {
    TASK_READY,
    TASK_RUNNING,
    TASK_DONE,
};

struct task {
    u64 rsp;               /* 切换时保存的栈指针 */
    const char *name;
    unsigned long switches; /* 被调度上 CPU 的次数 */
    int state;
    unsigned long slice;   /* 本时间片剩余 tick */
};

/* 把当前执行流登记为 0 号任务（main），必须在 task_create 之前调用。 */
void scheduler_init(void);
int task_create(const char *name, void (*entry)(void));

void schedule(void);
void scheduler_tick(void);
void task_exit(void) __attribute__((noreturn));

/* 暂停/恢复时间片轮转（内核线程仍被中断，只是不切换）。
 * ring3 演示期间用它：用户地址空间里没有内核堆，无法安全切到内核任务。 */
void scheduler_pause(void);
void scheduler_resume(void);

struct task *task_current(void);
struct task *task_at(int index);
int task_count(void);
unsigned long scheduler_switches(void);

/* 汇编实现：保存 callee-saved + rflags 到 *prev_rsp，换到 next_rsp 继续。 */
void switch_context(u64 *prev_rsp, u64 next_rsp);

#endif
