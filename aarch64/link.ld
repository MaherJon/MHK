/* MHK AArch64 引导内核链接脚本。
 *
 * 镜像基址默认 0x40080000：QEMU `virt` 的 RAM 基址是 0x40000000，arm64 Linux
 * Image 头的 text_offset 取 0x80000，装载器据此把镜像放在 RAM+0x80000。
 *
 * 真机（Redmi Note 5A / MSM8937）的 RAM 基址是 0x80000000，Android boot image
 * 头里的 kernel_addr 决定装载地址（通常 0x80008000），构建时用
 *   -C link-arg=--defsym=__image_base=0x80008000
 * 覆盖本默认值即可，其余布局完全一致。
 */
/* 基址：真机构建时用 `--defsym=__image_base=0x80008000` 覆盖，
 * 未提供时由 PROVIDE 落到 QEMU virt 的默认值。
 * （PROVIDE 只在符号「未被定义」时才赋值，正好符合这里的需求；
 *  用 `DEFINED()` 三元表达式在 lld 下会把 --defsym 的值再覆盖回默认值。） */
PROVIDE(__image_base = 0x40080000);
/* Image 头里的 text_offset：默认 QEMU virt（RAM 0x40000000 + 0x80000）。
 * 真机脚本会覆盖成 kernel_addr - RAM 基址。 */
PROVIDE(__text_offset = 0x80000);

ENTRY(_start)
SECTIONS
{
    . = __image_base;

    /* Image 头（64 字节）+ 启动汇编，必须位于镜像最前端 */
    .text : {
        KEEP(*(.text.head))
        *(.text .text.*)
    }

    /* 异常向量表：硬件要求 2 KiB 对齐 */
    . = ALIGN(2048);
    .vectors : {
        KEEP(*(.vectors))
    }

    . = ALIGN(4096);
    .rodata : {
        *(.rodata .rodata.*)
    }

    . = ALIGN(4096);
    .data : {
        *(.data .data.*)
    }

    . = ALIGN(4096);
    __bss_start = .;
    .bss (NOLOAD) : {
        *(.bss .bss.*)
        *(COMMON)
    }
    . = ALIGN(4096);
    __bss_end = .;

    /* 引导栈 64 KiB：放在 BSS 之后，不占镜像体积（NOLOAD 区之后仅推进地址） */
    . = ALIGN(4096);
    . += 0x10000;
    __stack_top = .;

    /DISCARD/ : {
        *(.comment)
        *(.eh_frame*)
        *(.note*)
    }
}
