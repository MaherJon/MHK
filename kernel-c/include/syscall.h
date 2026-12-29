/* 系统调用（int 0x80）。
 *
 * 约定：rax = 调用号，rdi/rsi/rdx = 参数，返回值写回 rax。
 * 这一阶段只有两个调用：write（写到串口，内核唯一的输出通道）与 exit（结束进程）。
 */
#ifndef MHK_SYSCALL_H
#define MHK_SYSCALL_H

struct trap_frame;

#define SYS_EXIT  0
#define SYS_WRITE 1

void syscall_dispatch(struct trap_frame *frame);

/* 自检用：来自 CPL=3 的调用次数（>0 才说明真的跑在 ring3）。 */
int syscall_user_calls(void);
int syscall_last_exit_code(void);

#endif
