#include "syscall.h"
#include "paging.h"
#include "serial.h"
#include "trap.h"

/* 汇编实现：切回内核 CR3 与内核栈，返回 usermode_enter 的调用者 */
void user_exit_to_kernel(u64 kernel_cr3) __attribute__((noreturn));

static int last_exit_code = -1;
static int user_calls;

void syscall_dispatch(struct trap_frame *frame)
{
    /* 门 DPL=3，但要确认真的是从用户态来的（内核态也可能触发 int 0x80） */
    if ((frame->cs & 3UL) == 3UL) {
        user_calls++;
    }

    switch (frame->rax) {
    case SYS_WRITE: {
        const char *buffer = (const char *)frame->rdi;
        unsigned long length = frame->rsi;
        if (length > 256) {
            length = 256; /* 自检用的小缓冲，限制长度防止越界读 */
        }
        for (unsigned long i = 0; i < length; i++) {
            if (buffer[i] == '\n') {
                serial_putc('\r');
            }
            serial_putc(buffer[i]);
        }
        frame->rax = length;
        break;
    }

    case SYS_EXIT:
        last_exit_code = (int)frame->rdi;
        /* 丢弃 ring3 的中断帧，直接回到内核里发起用户态运行的地方 */
        user_exit_to_kernel(paging_root());
        break;

    default:
        frame->rax = (u64)-1;
        break;
    }
}

int syscall_user_calls(void)
{
    return user_calls;
}

int syscall_last_exit_code(void)
{
    return last_exit_code;
}
