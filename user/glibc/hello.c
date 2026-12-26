/* Linux ABI 兼容性验收程序。
 *
 * 用**主机 gcc 静态链接真实 glibc** 编译（见 Makefile 的 glibc-hello 目标）：
 *   gcc -static -no-pie -O2 -s -Wl,-Ttext-segment=0x20000000 ...
 *
 * 程序本身没什么特别：printf 走 glibc 的 stdio（缓冲 + write 系统调用），
 * getpid 走 Linux 系统调用编号，退出时 glibc 刷新缓冲区并调用 exit_group。
 * 能跑通就说明内核提供的内存/TLS/系统调用面足以支撑一个真实的 C 运行库。
 */
#include <stdio.h>
#include <unistd.h>

int main(void) {
    printf("hello from glibc (pid=%d)\n", (int)getpid());
    fflush(stdout);
    return 0;
}
