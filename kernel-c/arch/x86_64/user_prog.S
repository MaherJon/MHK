/* ring3 演示程序：写一行字，然后 exit(42)。
 *
 * 关键约束：这段代码会被整体拷贝到 0x400000 执行，所以只能使用
 * 位置无关寻址（RIP 相对）；链接地址在内核镜像里无所谓。
 * 系统调用约定见 include/syscall.h：rax=号，rdi/rsi=参数。
 */
.section .usertext, "ax"
.code64
.global user_program_start
.global user_program_end

user_program_start:
    /* write(buf, len) */
    movq $1, %rax
    leaq user_message(%rip), %rdi
    movq $(user_message_end - user_message), %rsi
    int $0x80

    /* exit(42) */
    movq $0, %rax
    movq $42, %rdi
    int $0x80

1:  jmp 1b           /* exit 正常不会返回；万一返回就死循环，等超时 */

user_message:
    .ascii "hello from ring3\n"
user_message_end:

user_program_end:
