/* MHK C 内核（x86_64）入口。
 *
 * 这一阶段的目标：把后续所有子系统都依赖的地基做实，并用实跑断言证明。
 *   1. kprintf —— 串口格式化输出，内核唯一的可观测通道；
 *   2. gdt/idt —— GDT(含 TSS/IST)、IDT 异常门与分发；
 *   3. pic     —— 8259 重映射并全部屏蔽（暂不开硬件中断）；
 *   4. pmm     —— Multiboot 内存图 → 4 KiB 位图帧分配器；
 *   5. paging  —— 4 KiB 页映射、2 MiB 大页拆分、地址翻译；
 *   6. heap    —— 由 pmm 供帧、按需映射的内核堆。
 * 中间任何一步不对都会走 kpanic（打印原因后停机），测试侧据此判定。
 */
#include "gdt.h"
#include "heap.h"
#include "idt.h"
#include "io.h"
#include "kprintf.h"
#include "kstring.h"
#include "multiboot.h"
#include "paging.h"
#include "panic.h"
#include "pic.h"
#include "pmm.h"
#include "sched.h"
#include "serial.h"
#include "syscall.h"
#include "timer.h"
#include "trap.h"
#include "types.h"
#include "userland.h"

extern char __kernel_end[];

/* 自检用的虚拟地址：768 MiB。在 -m 128M 的机器上不是 RAM，
 * 但仍落在引导加载器建立的恒等映射（0..1 GiB 大页）之内。 */
#define TEST_VA 0x30000000UL

static void selftest_kprintf(void)
{
    int n = kprintf("kprintf: %s %d %u %x %p\n", "str", -7, 4000000000u, 0xBEEFu,
                    (void *)0x1234);

    kprintf("kprintf: format ok (%d chars)\n", n);
}

static void selftest_gdt(void)
{
    u64 base;
    u16 limit;

    gdt_query(&base, &limit);
    if (limit != 7 * 8 - 1) {
        kpanic("gdt: GDTR limit is %lu, expected 55", (unsigned long)limit);
    }
    if (base == 0) {
        kpanic("gdt: GDTR base is 0");
    }
    if (read_cs() != GDT_KERNEL_CODE) {
        kpanic("gdt: CS is 0x%lx", (unsigned long)read_cs());
    }
    if (read_ss() != GDT_KERNEL_DATA) {
        kpanic("gdt: SS is 0x%lx", (unsigned long)read_ss());
    }
    if (read_tr() != GDT_TSS) {
        kpanic("gdt: TR is 0x%lx (ltr failed)", (unsigned long)read_tr());
    }
    if (gdt_ist_top(0) == 0) {
        kpanic("gdt: IST1 stack top is not set");
    }
    kprintf("gdt: reload ok (cs 0x%lx, ss 0x%lx, tr 0x%lx)\n", (unsigned long)read_cs(),
            (unsigned long)read_ss(), (unsigned long)read_tr());
}

static void selftest_idt(void)
{
    u64 base;
    u16 limit;

    idt_query(&base, &limit);
    if (limit != 256 * 16 - 1) {
        kpanic("idt: IDTR limit is %lu", (unsigned long)limit);
    }
    if (idt_gate_ist(8) != 1) {
        kpanic("idt: #DF gate is not on IST1");
    }

    /* int3 / int 0x80：软件中断必须真的进到 C 分发里再 iret 回来 */
    unsigned long before = trap_breakpoint_count();
    __asm__ volatile("int3");
    if (trap_breakpoint_count() != before + 1) {
        kpanic("idt: int3 did not reach the handler");
    }

    before = trap_softint_count();
    /* 0x80 现在走系统调用分发，用非法调用号避免意外 exit */
    __asm__ volatile("movq $0xFFFF, %%rax\n\tint $0x80" ::: "rax");
    if (trap_softint_count() != before + 1) {
        kpanic("idt: int 0x80 did not reach the handler");
    }

    /* #PF 恢复：handler 补上缺页映射后 iret，出错指令重试成功 */
    volatile u64 *probe = (volatile u64 *)0x50000000UL;
    unsigned long frame = pmm_alloc_frame();
    if (frame == 0) {
        kpanic("idt: out of frames for page-fault test");
    }
    if (paging_translate(paging_root(), (u64)probe) != 0) {
        kpanic("idt: probe address is already mapped");
    }
    trap_expect_page_fault(frame);
    u64 value = *probe;
    if (trap_page_fault_count() != 1) {
        kpanic("idt: page fault handler did not run");
    }
    if (value != 0) {
        kpanic("idt: recovered page is not zeroed");
    }
    if (paging_translate(paging_root(), (u64)probe) != frame) {
        kpanic("idt: fault repair mapped the wrong frame");
    }
    paging_unmap(paging_root(), (u64)probe);
    pmm_free_frame(frame);

    kprintf("idt: int3 / int 0x80 / #PF recovery ok\n");
}

static void selftest_pic(void)
{
    if (pic_mask_state(0) != 0xFF || pic_mask_state(1) != 0xFF) {
        kpanic("pic: lines not all masked (0x%lx/0x%lx)", (unsigned long)pic_mask_state(0),
               (unsigned long)pic_mask_state(1));
    }
    pic_unmask(0);
    if (pic_mask_state(0) != 0xFE) {
        kpanic("pic: unmask IRQ0 readback is 0x%lx", (unsigned long)pic_mask_state(0));
    }
    pic_mask(0);
    if (pic_mask_state(0) != 0xFF) {
        kpanic("pic: mask IRQ0 readback is 0x%lx", (unsigned long)pic_mask_state(0));
    }
    kprintf("pic: mask/unmask readback ok\n");
}

/* ---- 定时器与调度 ---------------------------------------------- */

static volatile unsigned long worker_a_loops;
static volatile unsigned long worker_b_loops;

static void worker_a(void)
{
    for (;;) {
        worker_a_loops++;
    }
}

static void worker_b(void)
{
    for (;;) {
        worker_b_loops++;
    }
}

/* 打开 IRQ0，让两个 worker 与 main 一起被 100 Hz 的 tick 抢占轮转。
 * 主任务是"观察者"：它在 hlt 里等 tick，被切回来时检查进度。 */
static void selftest_timer_sched(void)
{
    scheduler_init();
    if (task_create("worker-a", worker_a) != 0 || task_create("worker-b", worker_b) != 0) {
        kpanic("sched: task creation failed");
    }

    timer_init();
    pic_unmask(0);
    interrupts_enable();

    unsigned long deadline = timer_ticks() + 30; /* 0.3 s @100 Hz */
    while (timer_ticks() < deadline) {
        __asm__ volatile("hlt");
    }
    interrupts_disable();

    if (worker_a_loops == 0 || worker_b_loops == 0) {
        kpanic("sched: worker-a=%lu worker-b=%lu, not both scheduled", worker_a_loops,
               worker_b_loops);
    }
    if (scheduler_switches() < 4) {
        kpanic("sched: only %lu context switches", scheduler_switches());
    }
    if (task_at(1)->state == TASK_DONE || task_at(2)->state == TASK_DONE) {
        kpanic("sched: a worker exited unexpectedly");
    }

    kprintf("timer: %lu ticks observed, %lu context switches\n", timer_ticks(),
            scheduler_switches());
    kprintf("sched: worker-a/b both ran (a=%lu, b=%lu loops)\n", worker_a_loops,
            worker_b_loops);
}

/* ---- 进程地址空间与 ring3 -------------------------------------- */

static void selftest_userland(void)
{
    int code = userland_run();

    /* 只有真的在 CPL=3 执行，系统调用帧里的 CS 才会是用户选择子 */
    if (syscall_user_calls() < 2) {
        kpanic("ring3: only %d syscalls came from CPL=3", syscall_user_calls());
    }
    if (code != 42) {
        kpanic("ring3: exit code is %d, expected 42", code);
    }
    kprintf("ring3: %d syscalls from cpl=3, exit code %d\n", syscall_user_calls(), code);
}

static void selftest_pmm(void)
{
    struct pmm_stats before = pmm_stats();

    if (before.free == 0) {
        kpanic("pmm: no free frames");
    }

    unsigned long a = pmm_alloc_frame();
    unsigned long b = pmm_alloc_frame();
    if (a == 0 || b == 0 || a == b) {
        kpanic("pmm: alloc returned %p / %p", (void *)a, (void *)b);
    }
    memset((void *)a, 0xA5, PAGE_SIZE);
    if (((volatile unsigned char *)a)[PAGE_SIZE - 1] != 0xA5) {
        kpanic("pmm: allocated frame is not writable");
    }
    if (pmm_frame_is_free(a)) {
        kpanic("pmm: allocated frame still reported free");
    }

    pmm_free_frame(a);
    pmm_free_frame(b);
    struct pmm_stats after = pmm_stats();
    if (after.free != before.free) {
        kpanic("pmm: frame leak (before %lu, after %lu)", before.free, after.free);
    }
    kprintf("pmm: alloc/free ok, %lu frames free\n", after.free);
}

static void selftest_paging(void)
{
    u64 root = paging_root();

    if (paging_translate(root, 0x200000) != 0x200000) {
        kpanic("paging: kernel identity map is broken");
    }
    if (!paging_is_huge(root, TEST_VA)) {
        kpanic("paging: expected a 2 MiB page at %p", (void *)TEST_VA);
    }
    if (paging_split_huge(root, TEST_VA) != 0) {
        kpanic("paging: split of 2 MiB page failed");
    }
    if (paging_is_huge(root, TEST_VA) || paging_translate(root, TEST_VA) != TEST_VA) {
        kpanic("paging: split lost the mapping");
    }
    kprintf("paging: 2 MiB -> 4 KiB split ok\n");

    unsigned long frame = pmm_alloc_frame();
    if (frame == 0) {
        kpanic("paging: out of frames for map test");
    }
    if (paging_map(root, TEST_VA + PAGE_SIZE, frame, PTE_PRESENT | PTE_WRITE) != 0) {
        kpanic("paging: map failed");
    }
    if (paging_translate(root, TEST_VA + PAGE_SIZE + 0x123) != frame + 0x123) {
        kpanic("paging: translate mismatch");
    }
    *(volatile unsigned char *)(TEST_VA + PAGE_SIZE) = 0x5A;
    *(volatile unsigned char *)(TEST_VA + PAGE_SIZE + 0x99) = 0xA5;
    if (*(volatile unsigned char *)frame != 0x5A ||
        *(volatile unsigned char *)(frame + 0x99) != 0xA5) {
        kpanic("paging: virtual/physical alias not coherent");
    }
    if (paging_unmap(root, TEST_VA + PAGE_SIZE) != 0) {
        kpanic("paging: unmap failed");
    }
    if (paging_translate(root, TEST_VA + PAGE_SIZE) != 0) {
        kpanic("paging: page still mapped after unmap");
    }
    pmm_free_frame(frame);
    /* 恢复恒等映射：内存更大的机器上这块物理页仍是 RAM，
     * 将来 pmm 分配它时要能通过物理地址直接访问。 */
    if (paging_map(root, TEST_VA + PAGE_SIZE, TEST_VA + PAGE_SIZE, PTE_PRESENT | PTE_WRITE) != 0) {
        kpanic("paging: restore identity mapping failed");
    }
    kprintf("paging: 4 KiB map/unmap ok\n");
}

static void selftest_heap(void)
{
    unsigned long before = heap_used();
    unsigned char *a = kmalloc(9000);
    unsigned char *b = kcalloc(16, 4);

    if (a == NULL || b == NULL) {
        kpanic("heap: allocation failed");
    }
    if (paging_translate(paging_root(), (u64)(unsigned long)a) == 0) {
        kpanic("heap: returned memory is not mapped");
    }
    if ((unsigned long)a < (unsigned long)b + 64 && (unsigned long)b < (unsigned long)a + 9000) {
        kpanic("heap: allocations overlap");
    }

    for (unsigned long i = 0; i < 9000; i++) {
        a[i] = (unsigned char)(i & 0x7F);
    }
    for (unsigned long i = 0; i < 9000; i++) {
        if (a[i] != (unsigned char)(i & 0x7F)) {
            kpanic("heap: data corrupted at offset %lu", i);
        }
    }
    for (unsigned long i = 0; i < 64; i++) {
        if (b[i] != 0) {
            kpanic("heap: kcalloc memory is not zeroed");
        }
    }

    kprintf("heap: allocation ok (%lu KiB used, %lu KiB mapped)\n",
            (heap_used() - before) >> 10, heap_reserved() >> 10);
}

void kmain(unsigned long mb_info, unsigned long pml4)
{
    serial_init();

    kprintf("MHK C kernel alive (x86_64, long mode)\n");
    kprintf("page tables: %p, kernel ends at %p\n", (void *)pml4, (void *)__kernel_end);

    const struct mb_info *info = (const struct mb_info *)(unsigned long)mb_info;
    if (mb_info != 0 && (info->flags & MB_FLAG_MEM) != 0) {
        kprintf("memory: lower %lu KiB, upper %lu KiB\n", (unsigned long)info->mem_lower,
                (unsigned long)info->mem_upper);
    }

    /* 先把 CPU 的描述符表换成内核自己的，再谈内存管理：
     * GDT 必须在 IDT 之前（门的选择子要指向新的代码段）。 */
    gdt_init();
    idt_init();
    pic_init();

    paging_init(pml4);
    pmm_init(mb_info);
    heap_init();

    selftest_kprintf();
    selftest_gdt();
    selftest_idt();
    selftest_pic();
    selftest_pmm();
    selftest_paging();
    selftest_heap();
    /* 放最后：会打开中断，之后内核进入"被定时器驱动"的状态 */
    selftest_timer_sched();
    /* 最后一个：切到独立地址空间的 CPL=3 跑用户程序，再回到内核 */
    selftest_userland();

    kprintf("all self-tests passed\n");
    kprintf("kmain reached; halting\n");
    halt_forever();
}
