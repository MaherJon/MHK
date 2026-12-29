#include "serial.h"
#include "io.h"

#define COM1 0x3F8

void serial_init(void)
{
    outb(COM1 + 1, 0x00); /* 关串口中断 */
    outb(COM1 + 3, 0x80); /* 打开 DLAB */
    outb(COM1 + 0, 0x01); /* 除数 1 => 115200 */
    outb(COM1 + 1, 0x00);
    outb(COM1 + 3, 0x03); /* 8N1 */
    outb(COM1 + 2, 0xC7); /* FIFO 打开并清空 */
    outb(COM1 + 4, 0x0B); /* DTR/RTS/OUT2 */
}

void serial_putc(char c)
{
    while ((inb(COM1 + 5) & 0x20) == 0) {
        /* 等发送保持寄存器空 */
    }
    outb(COM1, (unsigned char)c);
}

void serial_write(const char *s)
{
    while (*s != '\0') {
        if (*s == '\n') {
            serial_putc('\r');
        }
        serial_putc(*s++);
    }
}
