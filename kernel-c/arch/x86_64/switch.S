/* 上下文切换：保存 callee-saved + rflags 到当前栈，换成新任务的栈后恢复。
 *
 * 栈帧形状（低地址 -> 高地址）：
 *   rflags | r15 r14 r13 r12 rbp rbx | rip(返回地址)
 * 新任务由 task_create 预先按同样形状布置，因此同一个函数既能"切换"，
 * 也能"首次启动"一个任务：popfq/pop 完六个寄存器后 ret 直接跳到入口。
 *
 * 保存与恢复必须严格对称：push 顺序 rbx rbp r12 r13 r14 r15 rflags，
 * 恢复顺序 rflags r15 r14 r13 r12 rbp rbx。
 */
.section .text.switch, "ax"
.code64
.global switch_context
switch_context:
    pushq %rbx
    pushq %rbp
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    pushfq
    movq %rsp, (%rdi)   /* *prev_rsp = 当前栈顶 */
    movq %rsi, %rsp     /* 换到新任务的栈 */
    popfq
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbp
    popq %rbx
    ret                 /* 新任务：跳到入口函数；老任务：回到调用点 */
