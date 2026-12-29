/* 用户态运行入口（ring3 演示与后续进程的基础）。
 *
 * 用内核镜像里嵌着的用户程序（.usertext，位置无关）建立地址空间，
 * iretq 掉到 CPL=3，等它通过 int 0x80 退出后再回到内核。
 */
#ifndef MHK_USERLAND_H
#define MHK_USERLAND_H

int userland_run(void); /* 返回用户程序的 exit 码 */

#endif
