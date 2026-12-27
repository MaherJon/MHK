/* MHK AArch64 启动汇编与异常向量表。
 *
 * 镜像格式是 arm64 Linux Image（Android 的 boot image 也用它）：
 * 前 64 字节是头，第一个字是一条跳过头部的分支指令。
 * LK / fastboot 从 kernel_addr 直接进入镜像首字节，QEMU 读头里的
 * text_offset 决定装载地址，两边都靠 code0 的那条 b 跳到真正的入口。
 */
    .section .text.head, "ax"
    .globl _start
_start:
    b       _entry              /* code0：跳过头 */
    .long   0                   /* code1：保留 */
    /* text_offset：镜像相对 RAM 基址的偏移。QEMU 按它决定装载地址
     * （0x80000 -> RAM+0x80000）；有些 LK 也会照它重定位，所以真机那边
     * link-phone.ld 把它设成 kernel_addr - RAM 基址（0x8000），两边一致 */
    .quad   __text_offset
    .quad   0                   /* image_size：装载器不依赖，留 0 */
    .quad   0                   /* flags：bit0=0 表示小端 */
    .quad   0                   /* res2 */
    .quad   0                   /* res3 */
    .quad   0                   /* res4 */
    .long   0x644d5241          /* magic："ARM\x64"（小端写出即 41 52 4d 64） */
    .long   0                   /* res5：补齐 64 字节 */

    .text
    .globl _entry
_entry:
    /* 引导器把设备树指针放在 x0（LK 与 QEMU 都是这个约定）。此刻还不能写进
     * DTB_PTR：它在 .bss 里，而下面要清零 .bss，会把刚存下的值抹掉。
     * 先放 callee-saved 的 x19（BSS 循环只用 x0/x1/x2，EL2 桩只用 x0），
     * 等 BSS 清完再落盘 */
    mov     x19, x0
    /* 顺手记下引导器交过来时的 SCTLR：如果 LK 没有关 MMU/缓存，这里能看出来 */
    mrs     x20, sctlr_el1

    mrs     x0, CurrentEL
    lsr     x0, x0, #2
    cmp     x0, #2
    b.eq    el2_entry
    b       el1_entry

/* EL2 -> EL1：QEMU 加 virtualization=on 或某些引导链会以 EL2 进入 */
el2_entry:
    mov     x0, #(1 << 31)      /* HCR_EL2.RW：EL1 跑 AArch64 */
    msr     hcr_el2, x0
    mov     x0, #0x3c5          /* SPSR_EL2：EL1h + DAIF 全屏蔽 */
    msr     spsr_el2, x0
    adr     x0, el1_entry
    msr     elr_el2, x0
    eret

el1_entry:
    ldr     x0, =__stack_top
    mov     sp, x0

    /* BSS 清零（引导栈在 __bss_end 之后，不会被清掉） */
    ldr     x0, =__bss_start
    ldr     x1, =__bss_end
1:  cmp     x0, x1
    b.hs    2f
    str     xzr, [x0], #8
    b       1b
2:
    /* BSS 已清零，这时才把引导器给的信息写进静态变量 */
    ldr     x0, =DTB_PTR
    str     x19, [x0]
    ldr     x0, =BOOT_SCTLR
    str     x20, [x0]

    /* 异常向量表 */
    ldr     x0, =__vectors
    msr     vbar_el1, x0
    isb

    /* 允许 EL0/EL1 使用 FP/SIMD：编译器可能用 NEON 实现 memcpy/memset，
     * CPACR_EL1.FPEN=0b11 之前任何 SIMD 访问都会陷入 */
    mov     x0, #(3 << 20)
    msr     cpacr_el1, x0
    isb

    bl      kmain
3:  wfe
    b       3b

/* ---------------------------------------------------------------------------
 * 异常向量表：16 个入口，每组 4 个（Synchronous / IRQ / FIQ / SError），
 * 每个入口固定 128 字节。
 * ------------------------------------------------------------------------- */
    .section .vectors, "ax"
    .balign 0x800
    .globl __vectors
__vectors:
    /* Current EL with SP0 */
    .balign 0x80
    mov     x18, #0
    b       exc_common
    .balign 0x80
    mov     x18, #1
    b       exc_common
    .balign 0x80
    mov     x18, #2
    b       exc_common
    .balign 0x80
    mov     x18, #3
    b       exc_common

    /* Current EL with SPx */
    .balign 0x80
    mov     x18, #4
    b       exc_common
    .balign 0x80
    mov     x18, #5
    b       exc_common
    .balign 0x80
    mov     x18, #6
    b       exc_common
    .balign 0x80
    mov     x18, #7
    b       exc_common

    /* Lower EL using AArch64 */
    .balign 0x80
    mov     x18, #8
    b       exc_common
    .balign 0x80
    mov     x18, #9
    b       exc_common
    .balign 0x80
    mov     x18, #10
    b       exc_common
    .balign 0x80
    mov     x18, #11
    b       exc_common

    /* Lower EL using AArch32 */
    .balign 0x80
    mov     x18, #12
    b       exc_common
    .balign 0x80
    mov     x18, #13
    b       exc_common
    .balign 0x80
    mov     x18, #14
    b       exc_common
    .balign 0x80
    mov     x18, #15
    b       exc_common

/* 统一入口：保存全部通用寄存器与 ESR/FAR/ELR/SPSR 到栈帧，调用 Rust 处理器。
 * 帧布局必须与 src/arch/exceptions.rs 的 `Frame` 一致（36 * 8 = 288 字节，
 * 保持 16 字节栈对齐）。x18 已被上面的向量入口用来存向量号。 */
    .balign 0x80
exc_common:
    sub     sp, sp, #(36 * 8)
    stp     x0, x1,   [sp, #0]
    stp     x2, x3,   [sp, #16]
    stp     x4, x5,   [sp, #32]
    stp     x6, x7,   [sp, #48]
    stp     x8, x9,   [sp, #64]
    stp     x10, x11, [sp, #80]
    stp     x12, x13, [sp, #96]
    stp     x14, x15, [sp, #112]
    stp     x16, x17, [sp, #128]
    stp     x18, x19, [sp, #144]
    stp     x20, x21, [sp, #160]
    stp     x22, x23, [sp, #176]
    stp     x24, x25, [sp, #192]
    stp     x26, x27, [sp, #208]
    stp     x28, x29, [sp, #224]
    str     x30,      [sp, #240]
    mrs     x0, esr_el1
    str     x0,       [sp, #248]
    mrs     x0, far_el1
    str     x0,       [sp, #256]
    mrs     x0, elr_el1
    str     x0,       [sp, #264]
    mrs     x0, spsr_el1
    str     x0,       [sp, #272]

    mov     x0, sp
    bl      exception_dispatch

    /* 处理器可以改帧里的 elr（例如跳过 BRK），所以要回写系统寄存器 */
    ldr     x0, [sp, #264]
    msr     elr_el1, x0
    ldr     x0, [sp, #272]
    msr     spsr_el1, x0
    ldp     x0, x1,   [sp, #0]
    ldp     x2, x3,   [sp, #16]
    ldp     x4, x5,   [sp, #32]
    ldp     x6, x7,   [sp, #48]
    ldp     x8, x9,   [sp, #64]
    ldp     x10, x11, [sp, #80]
    ldp     x12, x13, [sp, #96]
    ldp     x14, x15, [sp, #112]
    ldp     x16, x17, [sp, #128]
    ldp     x18, x19, [sp, #144]
    ldp     x20, x21, [sp, #160]
    ldp     x22, x23, [sp, #176]
    ldp     x24, x25, [sp, #192]
    ldp     x26, x27, [sp, #208]
    ldp     x28, x29, [sp, #224]
    ldr     x30,      [sp, #240]
    add     sp, sp, #(36 * 8)
    eret
