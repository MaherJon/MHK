/* 硬件中断（IRQ）分发。
 *
 * PIC 重映射后 IRQ0..15 对应中断向量 32..47，入口桩与异常共用。
 * 目前只有 IRQ0（PIT）有真实处理，其余只是应答（都还屏蔽着）。
 */
#ifndef MHK_IRQ_H
#define MHK_IRQ_H

void irq_dispatch(unsigned irq);

#endif
