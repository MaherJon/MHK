/* 32 位加载器的链接脚本（ELF32 / EM_386，QEMU Multiboot 用）。
 * 64 位内核以扁平 blob 的形式放在 0x200000，加载器远跳到这里。 */
ENTRY(_start)

SECTIONS
{
    . = 1M;

    .boot ALIGN(8) : {
        KEEP(*(.multiboot))
        *(.loader)
    }

    .text ALIGN(4K) : { *(.text .text.*) }
    .rodata ALIGN(4K) : { *(.rodata .rodata.*) }
    .data ALIGN(4K) : { *(.data .data.*) }
    .bss ALIGN(4K) : { *(COMMON) *(.bss .bss.*) }

    /* 64 位内核 blob：必须与 boot32.S 里的 KERNEL64 一致 */
    . = 0x200000;
    .kernel64 ALIGN(16) : { *(.kernel64) }

    /DISCARD/ : {
        *(.comment)
        *(.note .note.*)
        *(.eh_frame .eh_frame_hdr)
    }
}
