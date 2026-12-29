/* 异常/中断入口桩。
 *
 * x86_64 的异常分两类：有些由 CPU 自动压入错误码（#DF/#TS/#NP/#SS/#GP/#PF/#AC/#CP…），
 * 有些不压。为了统一栈帧布局，不压错误码的向量由桩自己补一个 0，
 * 这样 C 侧只需要按 `struct trap_frame` 解释一次。
 *
 * 帧的压栈顺序（地址从低到高）：通用寄存器 ← vector ← error ← CPU 压的 rip/cs/rflags/(rsp/ss)
 */
.section .text.isr, "ax"
.code64

.macro ISR_NOERR num
.global isr\num
isr\num:
    pushq $0
    pushq $\num
    jmp isr_common
.endm

.macro ISR_ERR num
.global isr\num
isr\num:
    pushq $\num
    jmp isr_common
.endm

/* 0..7：无错误码 */
ISR_NOERR 0
ISR_NOERR 1
ISR_NOERR 2
ISR_NOERR 3
ISR_NOERR 4
ISR_NOERR 5
ISR_NOERR 6
ISR_NOERR 7
/* 8..31：按 Intel 手册决定是否需要错误码 */
ISR_ERR   8
ISR_NOERR 9
ISR_ERR   10
ISR_ERR   11
ISR_ERR   12
ISR_ERR   13
ISR_ERR   14
ISR_NOERR 15
ISR_NOERR 16
ISR_ERR   17
ISR_NOERR 18
ISR_NOERR 19
ISR_NOERR 20
ISR_ERR   21
ISR_NOERR 22
ISR_NOERR 23
ISR_NOERR 24
ISR_NOERR 25
ISR_NOERR 26
ISR_NOERR 27
ISR_NOERR 28
ISR_ERR   29
ISR_ERR   30
ISR_NOERR 31

/* 0x80：软件中断（后面给系统调用用），走同一套分发 */
ISR_NOERR 128

/* 硬件中断：PIC 重映射后 IRQ0..15 落在向量 32..47，同样压一个 0 当错误码 */
.macro IRQ_STUB num
.global irq\num
irq\num:
    pushq $0
    pushq $(32 + \num)
    jmp isr_common
.endm

IRQ_STUB 0
IRQ_STUB 1
IRQ_STUB 2
IRQ_STUB 3
IRQ_STUB 4
IRQ_STUB 5
IRQ_STUB 6
IRQ_STUB 7
IRQ_STUB 8
IRQ_STUB 9
IRQ_STUB 10
IRQ_STUB 11
IRQ_STUB 12
IRQ_STUB 13
IRQ_STUB 14
IRQ_STUB 15

isr_common:
    pushq %rax
    pushq %rcx
    pushq %rdx
    pushq %rbx
    pushq %rbp
    pushq %rsi
    pushq %rdi
    pushq %r8
    pushq %r9
    pushq %r10
    pushq %r11
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15

    cld
    movq %rsp, %rdi          /* 参数：trap_frame 指针 */
    movq %rsp, %rbp          /* 备份未对齐的 rsp */
    andq $-16, %rsp          /* SysV：调用前 16 字节对齐 */
    call trap_dispatch
    movq %rbp, %rsp

    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %r11
    popq %r10
    popq %r9
    popq %r8
    popq %rdi
    popq %rsi
    popq %rbp
    popq %rbx
    popq %rdx
    popq %rcx
    popq %rax

    addq $16, %rsp           /* vector + error */
    iretq

.section .rodata
.balign 8
.global isr_stub_table
isr_stub_table:
    .quad isr0,  isr1,  isr2,  isr3,  isr4,  isr5,  isr6,  isr7
    .quad isr8,  isr9,  isr10, isr11, isr12, isr13, isr14, isr15
    .quad isr16, isr17, isr18, isr19, isr20, isr21, isr22, isr23
    .quad isr24, isr25, isr26, isr27, isr28, isr29, isr30, isr31

.global irq_stub_table
irq_stub_table:
    .quad irq0,  irq1,  irq2,  irq3,  irq4,  irq5,  irq6,  irq7
    .quad irq8,  irq9,  irq10, irq11, irq12, irq13, irq14, irq15
