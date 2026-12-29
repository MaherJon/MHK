#include "gdt.h"
#include "io.h"
#include "kprintf.h"
#include "kstring.h"

/* 段属性常量：
 *   代码段：present | DPL | S=1 | 可执行 | 可读 | L=1（64 位）| G=1
 *   数据段：present | DPL | S=1 | 可写        | G=1
 * 64 位下 base/limit 基本被忽略，但 G=1/limit=0xFFFFF 仍是惯例。 */
#define SEG_KERNEL_CODE 0x00AF9A000000FFFFUL
#define SEG_KERNEL_DATA 0x00CF92000000FFFFUL
#define SEG_USER_CODE   0x00AFFA000000FFFFUL
#define SEG_USER_DATA   0x00CFF2000000FFFFUL

#define TSS_TYPE_AVAILABLE64 0x89UL

/* 64 位 TSS：只有 rsp0..rsp2、7 个 IST 和 I/O 位图基址有用。 */
struct tss64 {
    u32 reserved0;
    u64 rsp0;
    u64 rsp1;
    u64 rsp2;
    u64 reserved1;
    u64 ist[7];
    u64 reserved2;
    u16 reserved3;
    u16 iomap_base;
} __attribute__((packed));

struct gdt_ptr {
    u16 limit;
    u64 base;
} __attribute__((packed));

/* 5 个普通段 + TSS 占 2 个槽（64 位描述符是 16 字节） */
#define GDT_SLOTS 7

static u64 gdt_table[GDT_SLOTS];
static struct tss64 tss;
static struct gdt_ptr gdtr;

/* 双故障专用栈（IST1）：栈坏掉时也有地方落脚 */
static u8 double_fault_stack[4096] __attribute__((aligned(16)));
/* ring3 进来时用的内核栈，留给后面的进程子系统 */
static u8 ring0_stack[8192] __attribute__((aligned(16)));

/* 远返回重载 CS：长模式下改 CS 只能靠 far return / far jump。 */
static void load_code_segment(void)
{
    __asm__ volatile(
        "pushq $0x08\n\t"
        "leaq 1f(%%rip), %%rax\n\t"
        "pushq %%rax\n\t"
        "lretq\n\t"
        "1:\n\t" ::: "rax", "memory");
}

static void load_data_segments(void)
{
    __asm__ volatile(
        "movw $0x10, %%ax\n\t"
        "movw %%ax, %%ds\n\t"
        "movw %%ax, %%es\n\t"
        "movw %%ax, %%ss\n\t"
        "movw %%ax, %%fs\n\t"
        "movw %%ax, %%gs\n\t" ::: "rax", "memory");
}

static void load_task_register(void)
{
    __asm__ volatile("ltr %0" ::"rm"((u16)GDT_TSS));
}

void gdt_init(void)
{
    gdt_table[0] = 0;
    gdt_table[1] = SEG_KERNEL_CODE;
    gdt_table[2] = SEG_KERNEL_DATA;
    gdt_table[3] = SEG_USER_CODE;
    gdt_table[4] = SEG_USER_DATA;

    memset(&tss, 0, sizeof tss);
    tss.rsp0 = (u64)ring0_stack + sizeof ring0_stack;
    tss.ist[0] = (u64)double_fault_stack + sizeof double_fault_stack;
    /* I/O 位图基址 = TSS 长度：越界，任何 in/out 都要走 IOPL 检查 */
    tss.iomap_base = (u16)sizeof tss;

    u64 base = (u64)&tss;
    u64 limit = sizeof tss - 1;
    gdt_table[5] = (limit & 0xFFFFUL) | ((base & 0xFFFFFFUL) << 16) |
                   (TSS_TYPE_AVAILABLE64 << 40) | (((limit >> 16) & 0xFUL) << 48) |
                   (((base >> 24) & 0xFFUL) << 56);
    gdt_table[6] = base >> 32;

    gdtr.limit = (u16)(sizeof gdt_table - 1);
    gdtr.base = (u64)gdt_table;
    __asm__ volatile("lgdt %0" ::"m"(gdtr));

    load_code_segment();
    load_data_segments();
    load_task_register();

    kprintf("gdt: loaded at %p, %u slots, tss=0x%lx, ist1 top %p\n", (void *)gdt_table,
            (unsigned)GDT_SLOTS, (unsigned long)GDT_TSS, (void *)tss.ist[0]);
}

void gdt_query(u64 *base, u16 *limit)
{
    struct gdt_ptr current;

    __asm__ volatile("sgdt %0" : "=m"(current));
    *base = current.base;
    *limit = current.limit;
}

u64 gdt_ist_top(unsigned index)
{
    if (index >= 7) {
        return 0;
    }
    return tss.ist[index];
}

u64 gdt_rsp0_stack_top(void)
{
    return tss.rsp0;
}
