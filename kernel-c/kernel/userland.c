#include "userland.h"
#include "gdt.h"
#include "kprintf.h"
#include "kstring.h"
#include "paging.h"
#include "panic.h"
#include "pmm.h"
#include "sched.h"
#include "space.h"
#include "syscall.h"

/* 用户程序在 arch/x86_64/user_prog.S，链接进内核镜像；位置无关，整体拷到用户页 */
extern const u8 user_program_start[];
extern const u8 user_program_end[];

/* 汇编实现：保存内核栈 -> 构造 iret 帧 -> 切 CR3 -> iretq 进 ring3（不返回） */
void user_enter(u64 entry, u64 user_rsp, u64 cr3, u64 frame_rsp);

#define USER_CODE_VA  0x400000UL /* 4 MiB，落在 PD[2] 的 2 MiB 大页里 */
#define USER_STACK_VA 0x800000UL /* 8 MiB */
#define USER_STACK_TOP (USER_STACK_VA + PAGE_SIZE)

int userland_run(void)
{
    struct address_space space;
    if (space_create(&space) != 0) {
        kpanic("space: cannot create address space");
    }

    unsigned long code_frame = pmm_alloc_frame();
    unsigned long stack_frame = pmm_alloc_frame();
    if (code_frame == 0 || stack_frame == 0) {
        kpanic("space: out of frames");
    }

    unsigned long code_size = (unsigned long)(user_program_end - user_program_start);
    if (code_size == 0 || code_size > PAGE_SIZE) {
        kpanic("userland: program size %lu does not fit one page", code_size);
    }
    memcpy((void *)code_frame, (const void *)user_program_start, code_size);

    if (space_map_user(&space, USER_CODE_VA, code_frame, PTE_PRESENT) != 0 ||
        space_map_user(&space, USER_STACK_VA, stack_frame,
                       PTE_PRESENT | PTE_WRITE) != 0) {
        kpanic("space: cannot map user pages");
    }

    /* 独立地址空间的硬证据：同一个虚拟地址在两个空间里指向不同的物理帧 */
    u64 kernel_view = paging_translate(paging_root(), USER_CODE_VA);
    if (kernel_view == code_frame) {
        kpanic("space: user mapping aliases the kernel identity map");
    }
    if (paging_translate(space.pml4, USER_CODE_VA) != code_frame) {
        kpanic("space: user mapping not visible in the new address space");
    }

    kprintf("space: pml4 %p (kernel %p), user code %p -> frame %p\n", (void *)space.pml4,
            (void *)paging_root(), (void *)USER_CODE_VA, (void *)code_frame);

    /* 演示期间不做任务切换：用户态的 ctx 只此一个，且 worker 的栈在内核堆区，
     * 用户地址空间里没有映射，贸然切换会 #PF。进程级调度留到下一步。 */
    scheduler_pause();
    user_enter(USER_CODE_VA, USER_STACK_TOP, space.pml4, gdt_rsp0_stack_top());
    scheduler_resume();

    return syscall_last_exit_code();
}
