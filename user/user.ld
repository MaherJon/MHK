/* 用户程序链接脚本。
 *
 * 基址必须是内核的 USER_PROGRAM_BASE（src/memory/paging.rs → 16 TiB）：
 * 内核的 ELF 加载器直接按 PT_LOAD 的 p_vaddr 建立映射，不再重定位，
 * 因此用户程序必须链接在它运行时的虚拟地址上。
 *
 * 段顺序按「可执行 -> 只读 -> 可写」排列，让加载器能合并出最少的三段：
 * 代码页不给写权限、数据页不给执行权限（NO_EXECUTE）。
 */
ENTRY(_start)

SECTIONS
{
    . = 0x100000000000;

    .text : {
        *(.text._start)
        *(.text .text.*)
    }

    .rodata : {
        *(.rodata .rodata.*)
    }

    .data : {
        *(.data .data.*)
        *(.got .got.*)
    }

    .bss : {
        *(.bss .bss.*)
        *(COMMON)
    }

    /* 调试信息不装载，直接丢弃，避免污染加载段 */
    /DISCARD/ : {
        *(.eh_frame .eh_frame_hdr)
        *(.comment)
        *(.note .note.*)
    }
}
