/* MHK C 内核 64 位入口：加载器已经把 CPU 切到长模式并跳到 0x200000。 */
.section .text.entry, "ax"
.code64
.global _start64
_start64:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %fs
    movw %ax, %gs
    movw %ax, %ss

    /* 清零 .bss 要用到 rdi/rsi，而它们正好是加载器传进来的两个参数
     * （Multiboot 信息指针、页表基址），先挪到被调用者保存寄存器里。 */
    movq %rdi, %rbx
    movq %rsi, %r12

    /* 内核以 objcopy 出的扁平二进制加载，.bss 是 NOBITS、不在文件里，
     * 所以进 C 之前必须自己把它清零（pmm 的大位图就躺在里面）。
     * 此时还不能用栈，全部用寄存器。 */
    movq $__bss_start, %rdi
    movq $__bss_end, %rsi
    cmpq %rsi, %rdi
    jae 2f
1:  movb $0, (%rdi)
    incq %rdi
    cmpq %rsi, %rdi
    jb 1b
2:
    movq %rbx, %rdi
    movq %r12, %rsi

    movq $stack_top, %rsp
    xorq %rbp, %rbp

    call kmain

3:  hlt
    jmp 3b

/* 栈放在 .bss：启动时已整体清零，也不需要占镜像文件的体积。 */
.section .bss
.align 16
stack:
    .skip 16384
stack_top:
