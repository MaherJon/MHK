#include "pic.h"
#include "io.h"
#include "kprintf.h"

#define PIC1_CMD  0x20
#define PIC1_DATA 0x21
#define PIC2_CMD  0xA0
#define PIC2_DATA 0xA1

#define ICW1_INIT 0x10 /* 需要初始化序列 */
#define ICW1_ICW4 0x01 /* 后面还有 ICW4 */
#define ICW4_8086 0x01 /* 8086/88 模式 */

#define PIC_EOI 0x20

void pic_init(void)
{
    /* 初始化期间必须关中断，避免 ICW 序列被半个中断打断 */
    interrupts_disable();

    outb(PIC1_CMD, ICW1_INIT | ICW1_ICW4);
    io_wait();
    outb(PIC2_CMD, ICW1_INIT | ICW1_ICW4);
    io_wait();

    /* ICW2：重映射向量基址，避开 0x08..0x0F 的 CPU 异常 */
    outb(PIC1_DATA, PIC_MASTER_VECTOR_BASE);
    io_wait();
    outb(PIC2_DATA, PIC_SLAVE_VECTOR_BASE);
    io_wait();

    /* ICW3：主片用 IRQ2 级联从片（位掩码 0x04），从片的级联身份是 2 */
    outb(PIC1_DATA, 0x04);
    io_wait();
    outb(PIC2_DATA, 0x02);
    io_wait();

    /* ICW4：8086 模式 */
    outb(PIC1_DATA, ICW4_8086);
    io_wait();
    outb(PIC2_DATA, ICW4_8086);
    io_wait();

    /* 16 条线全部屏蔽：现在没有中断服务程序，开了就是死循环 */
    outb(PIC1_DATA, 0xFF);
    outb(PIC2_DATA, 0xFF);

    kprintf("pic: remapped to 0x%x/0x%x, all 16 lines masked\n", PIC_MASTER_VECTOR_BASE,
            PIC_SLAVE_VECTOR_BASE);
}

void pic_mask(unsigned irq)
{
    unsigned short port = irq < 8 ? PIC1_DATA : PIC2_DATA;
    unsigned char bit = (unsigned char)(1u << (irq & 7));

    outb(port, (unsigned char)(inb(port) | bit));
}

void pic_unmask(unsigned irq)
{
    unsigned short port = irq < 8 ? PIC1_DATA : PIC2_DATA;
    unsigned char bit = (unsigned char)(1u << (irq & 7));

    /* 从片的线要同时打开主片的级联线 IRQ2，否则中断根本传不上来 */
    if (irq >= 8) {
        outb(PIC1_DATA, (unsigned char)(inb(PIC1_DATA) & (unsigned char)~(1u << 2)));
    }
    outb(port, (unsigned char)(inb(port) & (unsigned char)~bit));
}

void pic_eoi(unsigned irq)
{
    if (irq >= 8) {
        outb(PIC2_CMD, PIC_EOI);
    }
    outb(PIC1_CMD, PIC_EOI);
}

unsigned char pic_mask_state(unsigned controller)
{
    return inb(controller == 0 ? PIC1_DATA : PIC2_DATA);
}
