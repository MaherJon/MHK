# MHK C 内核（x86_64）构建入口
#
# 目录结构（按子系统划分）：
#   boot/            引导与中断入口（汇编 + 链接脚本）
#   include/         公共头文件（所有模块共享）
#   arch/x86_64/     架构相关：GDT / IDT / 异常分发 / PIC
#   drivers/         设备驱动：串口
#   kernel/          内核核心：入口、打印、panic
#   lib/             通用库：内存与字符串函数
#   mm/              内存管理：帧分配、页表、内核堆
#
# 依赖：主机 gcc（freestanding，不用 libc/libgcc）、binutils 的 ld/objcopy、QEMU。
# 引导走 Multiboot1 + 两层结构：ELF32 加载器（QEMU -kernel 只认 32 位 ELF）
# 负责长模式切换，然后把控制权交给 0x200000 处的 64 位内核 blob。

CC      := gcc
LD      := ld
OBJCOPY := objcopy
BUILD   := build
INC     := include
TARGET  := $(BUILD)/mhk.elf

CFLAGS  := -std=gnu11 -O2 -g -I$(INC) -MMD -MP \
           -ffreestanding -fno-pic -fno-pie -fno-stack-protector \
           -fno-asynchronous-unwind-tables -fno-unwind-tables \
           -mno-red-zone -mno-sse -mno-mmx -mcmodel=small \
           -Wall -Wextra -Werror
ASFLAGS64 := $(CFLAGS)
ASFLAGS32 := -m32 -ffreestanding -fno-pic -fno-pie -mno-red-zone

SRCS := kernel/kmain.c kernel/kprintf.c kernel/panic.c kernel/sched.c \
        kernel/syscall.c kernel/userland.c \
        lib/kstring.c \
        arch/x86_64/gdt.c arch/x86_64/idt.c arch/x86_64/trap.c \
        arch/x86_64/pic.c arch/x86_64/irq.c arch/x86_64/timer.c \
        drivers/serial.c \
        mm/pmm.c mm/paging.c mm/heap.c mm/space.c

OBJS64 := $(BUILD)/boot/start64.o $(BUILD)/boot/isr.o \
          $(BUILD)/arch/x86_64/switch.o $(BUILD)/arch/x86_64/usermode.o \
          $(BUILD)/arch/x86_64/user_prog.o \
          $(patsubst %.c,$(BUILD)/%.o,$(SRCS))

.PHONY: all kernel run test clean

all: kernel

kernel: $(TARGET)

# ---- 64 位 C 源码 ----
$(BUILD)/%.o: %.c
	@mkdir -p $(dir $@)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/boot/start64.o: boot/start64.S
	@mkdir -p $(dir $@)
	$(CC) $(ASFLAGS64) -c $< -o $@

$(BUILD)/boot/isr.o: boot/isr.S
	@mkdir -p $(dir $@)
	$(CC) $(ASFLAGS64) -c $< -o $@

$(BUILD)/arch/x86_64/switch.o: arch/x86_64/switch.S
	@mkdir -p $(dir $@)
	$(CC) $(ASFLAGS64) -c $< -o $@

$(BUILD)/arch/x86_64/usermode.o: arch/x86_64/usermode.S
	@mkdir -p $(dir $@)
	$(CC) $(ASFLAGS64) -c $< -o $@

$(BUILD)/arch/x86_64/user_prog.o: arch/x86_64/user_prog.S
	@mkdir -p $(dir $@)
	$(CC) $(ASFLAGS64) -c $< -o $@

$(BUILD)/kernel64.elf: $(OBJS64) boot/linker64.ld
	$(LD) -m elf_x86_64 -nostdlib -T boot/linker64.ld -o $@ $(OBJS64)

$(BUILD)/kernel64.bin: $(BUILD)/kernel64.elf
	$(OBJCOPY) -O binary $< $@

$(BUILD)/kernel64_blob.o: $(BUILD)/kernel64.bin
	$(OBJCOPY) -I binary -O elf32-i386 -B i386 \
		--rename-section .data=.kernel64,alloc,load,readonly,data,contents $< $@

# ---- 32 位加载器：ELF32（EM_386） ----
$(BUILD)/boot/boot32.o: boot/boot32.S
	@mkdir -p $(dir $@)
	$(CC) $(ASFLAGS32) -c $< -o $@

$(TARGET): $(BUILD)/boot/boot32.o $(BUILD)/kernel64_blob.o boot/linker32.ld
	$(LD) -m elf_i386 -nostdlib -T boot/linker32.ld -o $@ \
		$(BUILD)/boot/boot32.o $(BUILD)/kernel64_blob.o
	@echo "  已生成 $@（$$(stat -c%s $@) 字节）"

## 交互启动（串口直通当前终端，Ctrl-A X 退出）
run: kernel
	qemu-system-x86_64 -kernel $(TARGET) -m 128M -serial stdio -display none

## 无头断言：抓串口输出，逐项确认 GDT/IDT/PIC 与内存管理的自检结果
test: kernel
	@rm -f $(BUILD)/serial.log
	@timeout 5 qemu-system-x86_64 -kernel $(TARGET) -m 128M \
		-serial file:$(BUILD)/serial.log -display none -no-reboot >/dev/null 2>&1 || true
	@set -e; \
	for want in \
		"MHK C kernel alive (x86_64, long mode)" \
		"memory: lower" \
		"kprintf: format ok" \
		"gdt: reload ok" \
		"idt: int3 / int 0x80 / #PF recovery ok" \
		"pic: mask/unmask readback ok" \
		"pmm: alloc/free ok" \
		"paging: 2 MiB -> 4 KiB split ok" \
		"paging: 4 KiB map/unmap ok" \
		"heap: allocation ok" \
		"timer: PIT 100 Hz" \
		"sched: worker-a/b both ran" \
		"space: pml4" \
		"hello from ring3" \
		"ring3: 2 syscalls from cpl=3, exit code 42" \
		"all self-tests passed" \
		"kmain reached; halting"; do \
		grep -qF "$$want" $(BUILD)/serial.log || { \
			echo "  ✗ 串口缺少：$$want"; sed -n '1,20p' $(BUILD)/serial.log; exit 1; }; \
		echo "  ✓ $$want"; \
	done
	@if grep -q "PANIC" $(BUILD)/serial.log; then \
		echo "  ✗ 内核 panic："; sed -n '/PANIC/,$p' $(BUILD)/serial.log; exit 1; \
	else echo "  ✓ 无 panic"; fi

clean:
	rm -rf $(BUILD)

-include $(OBJS64:.o=.d)
