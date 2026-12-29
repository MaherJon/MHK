/* MHK C 内核 32 位加载器（Multiboot1，EM_386）。
 *
 * QEMU 的 `-kernel` 只接受 32 位 ELF 做 Multiboot 镜像，所以引导分成两层：
 *   - 这个 ELF32 加载器：建恒等映射页表、开 PAE/LME/分页、载入自己的 GDT，
 *     然后远跳到 0x200000 —— 那里是 64 位内核 blob（objcopy 成二进制后
 *     作为 .kernel64 段链在这里）；
 *   - 64 位内核（start64.S + C 代码）按 0x200000 链接，独立编译。
 *
 * 这样整条引导链路都是我们自己的代码，不依赖任何外部 bootloader。
 */

.set MB_MAGIC,    0x1BADB002
.set MB_FLAGS,    0x00000003          /* 页对齐模块 + 提供内存信息 */
.set MB_CHECKSUM, -(MB_MAGIC + MB_FLAGS)
.set KERNEL64,    0x00200000          /* 64 位内核的加载地址 */

.section .multiboot, "a"
.align 4
.long MB_MAGIC
.long MB_FLAGS
.long MB_CHECKSUM

.section .loader, "ax"
.code32
.global _start
_start:
    cli
    movl %ebx, mb_info                /* Multiboot 信息结构指针 */

    /* 三张页表清零：PML4 + PDPT + PD */
    leal pml4, %edi
    xorl %eax, %eax
    movl $(3 * 4096 / 4), %ecx
    rep stosl

    /* PML4[0] -> PDPT，PDPT[0] -> PD */
    leal pdpt, %eax
    orl $0x3, %eax
    movl %eax, pml4
    leal pd, %eax
    orl $0x3, %eax
    movl %eax, pdpt

    /* PD[i] = i * 2 MiB | present|rw|PS，覆盖 0..1 GiB */
    leal pd, %edi
    movl $0x83, %eax
    movl $512, %ecx
1:
    movl %eax, (%edi)
    addl $0x200000, %eax
    addl $8, %edi
    loop 1b

    movl %cr4, %eax
    orl $0x20, %eax                   /* CR4.PAE */
    movl %eax, %cr4

    movl $0xC0000080, %ecx            /* IA32_EFER */
    rdmsr
    orl $0x100, %eax                  /* EFER.LME */
    wrmsr

    leal pml4, %eax
    movl %eax, %cr3

    lgdt gdt64_ptr                    /* 长模式必须用自己的 GDT */

    movl %cr0, %eax
    orl $0x80000001, %eax             /* CR0.PG | CR0.PE */
    movl %eax, %cr0

    /* 参数：rdi = Multiboot info，rsi = 页表基址（低 32 位已足够） */
    movl mb_info, %edi
    movl $pml4, %esi
    ljmp $0x08, $KERNEL64

.section .data
.align 8
gdt64:
    .quad 0
    .quad 0x00AF9A000000FFFF          /* 64 位代码段 */
    .quad 0x00AF92000000FFFF          /* 数据段 */
gdt64_ptr:
    .word gdt64_ptr - gdt64 - 1
    .long gdt64
mb_info:
    .long 0

.section .bss
.align 4096
pml4:
    .skip 4096
pdpt:
    .skip 4096
pd:
    .skip 4096
