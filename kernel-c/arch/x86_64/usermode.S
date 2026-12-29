/* 进入 / 离开 ring3 的汇编部分。
 *
 * user_enter 在"恒等映射区"里搭 iret 帧：用户地址空间没有映射内核堆
 * （0x40000000，内核任务栈所在），所以切 CR3 之后不能再用内核栈。
 * 这里改用 GDT 里那块 rsp0 栈（0x20xxxx，1 GiB 以内，两个空间都可见）。
 */

/* 保存进入用户态前的内核栈，exit 时恢复 */
.section .bss
.balign 8
.global user_kernel_rsp
user_kernel_rsp:
    .quad 0

.section .text.usermode, "ax"
.code64

/* void user_enter(u64 entry, u64 user_rsp, u64 cr3, u64 frame_rsp) */
.global user_enter
user_enter:
    pushq %rbp
    movq %rsp, %rbp
    pushq %rbx
    movq %rsp, user_kernel_rsp(%rip)  /* 记住内核栈，user_exit_to_kernel 会回来 */

    movq %rcx, %rsp                   /* 切到恒等映射区里的 rsp0 栈 */
    pushq $0x23                       /* SS  = GDT_USER_DATA | 3 */
    pushq %rsi                        /* RSP = 用户栈顶 */
    pushq $0x202                      /* RFLAGS：IF=1，bit1 恒 1 */
    pushq $0x1B                       /* CS  = GDT_USER_CODE | 3 */
    pushq %rdi                        /* RIP = 用户入口 */
    movq %rdx, %cr3                   /* 切到进程地址空间 */
    iretq                             /* 掉到 ring3 */

/* void user_exit_to_kernel(u64 kernel_cr3) —— 由 syscall exit 调用，不返回 */
.global user_exit_to_kernel
user_exit_to_kernel:
    movq %rdi, %cr3                   /* 先回内核地址空间（内核栈在堆区，只有它能访问） */
    movq user_kernel_rsp(%rip), %rsp
    popq %rbx
    popq %rbp
    ret                               /* 回到 userland_run 里 user_enter 之后 */
