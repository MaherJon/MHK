/* COM1 串口输出。
 *
 * 这一阶段串口是内核唯一的可观测通道（Rust 版同样先做串口），
 * 无头 QEMU 测试直接抓串口文件做断言，所以这里不做缓冲、直接轮询写。
 */
#ifndef MHK_SERIAL_H
#define MHK_SERIAL_H

void serial_init(void);
void serial_putc(char c);
void serial_write(const char *s);

#endif
