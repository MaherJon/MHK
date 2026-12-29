/* 8259A 可编程中断控制器（PIC）。
 *
 * 上电默认把 IRQ0..7 映射到 0x08..0x0F，和 CPU 异常向量重叠，
 * 所以第一件事就是重映射到 0x20..0x2F。这一阶段不开硬件中断：
 * 重映射完成后把 16 条线全部屏蔽，等调度器（定时器）再去打开。
 */
#ifndef MHK_PIC_H
#define MHK_PIC_H

#define PIC_MASTER_VECTOR_BASE 0x20
#define PIC_SLAVE_VECTOR_BASE  0x28

void pic_init(void);
void pic_mask(unsigned irq);
void pic_unmask(unsigned irq);
void pic_eoi(unsigned irq);

/* 读中断屏蔽寄存器：0 = 主片，1 = 从片。用于验证重映射/屏蔽真的写进去了。 */
unsigned char pic_mask_state(unsigned controller);

#endif
