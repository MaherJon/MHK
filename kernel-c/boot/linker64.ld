/* 64 位内核的链接脚本：基址 0x200000，与 32 位加载器的 KERNEL64 一致。
 *
 * 产物经 objcopy -O binary 变成扁平镜像，.bss 属于 NOBITS，不会出现在文件里，
 * 因此由 start64.S 在跳进 C 之前按 __bss_start..__bss_end 手工清零。
 * __kernel_end 给帧分配器用：从这里往下的物理内存全部是内核占用的。
 */
ENTRY(_start64)

SECTIONS
{
    . = 0x200000;

    .text ALIGN(16) : {
        *(.text.entry)
        *(.text .text.*)
    }

    /* ring3 演示程序：只读可执行，运行时会被整体拷贝到用户页 */
    .usertext ALIGN(16) : { *(.usertext) }

    .rodata ALIGN(16) : { *(.rodata .rodata.*) }
    .data ALIGN(16) : { *(.data .data.*) }

    .bss ALIGN(16) : {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(16);
        __bss_end = .;
    }

    __kernel_end = ALIGN(4096);

    /DISCARD/ : {
        *(.comment)
        *(.note .note.*)
        *(.eh_frame .eh_frame_hdr)
    }
}
