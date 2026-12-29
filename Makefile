# MHK（MAHE Kernel）开发入口
# 依赖：rust-toolchain.toml 指定的 nightly + cargo install bootimage --version '^0.10'

TARGET   := x86_64-blog_os.json
VERSION  := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)

# AArch64 引导内核（aarch64/，独立 workspace）。产物是 arm64 Linux Image，
# 既能被 QEMU `-kernel` 直接装载，也是 Android boot image 的 kernel 段。
AARCH64_DIR  := aarch64
AARCH64_TGT  := aarch64-unknown-none
AARCH64_ELF  := $(AARCH64_DIR)/target/$(AARCH64_TGT)/release/mhk_aarch64
AARCH64_IMG  := $(AARCH64_ELF).img
# 镜像补齐大小：必须不小于内核运行时足迹（.bss + 64 KiB 引导栈，约 124 KiB）。
# LK 会把设备树紧接在 kernel 段之后摆放，若声明给 boot image 的 kernel_size
# 小于运行时足迹，设备树会直接盖掉 .bss 与栈。
AARCH64_IMG_PAD := 262144
# rustup 的 llvm-tools-preview 自带 llvm-objcopy（主机 binutils 未必支持 aarch64）
LLVM_OBJCOPY := $(shell rustc --print sysroot)/lib/rustlib/$(shell rustc -vV | sed -n 's/^host: //p')/bin/llvm-objcopy
# 链接脚本：默认 link.ld（基址 0x40080000，QEMU virt）；
# 真机用 link-phone.ld（基址 0x80008000 = boot image 的 kernel_addr）。
# RUSTFLAGS 会覆盖 .cargo/config.toml 里的 rustflags，所以这里要给全。
AARCH64_LD := link.ld
AARCH64_RUSTFLAGS := -C link-arg=-T$(AARCH64_LD)
# 构建特性（例如 probe：最小探针镜像）
AARCH64_FEATURES ?=
# 打包产物名（probe 镜像用 mhk-probe-boot.img，避免覆盖正式镜像）
BOOT_OUT ?= mhk-boot.img
# 真机 boot image 头版本：原厂镜像是 v0（设备树追加在内核段里，见下）
BOOT_HEADER_VERSION ?= 0
# 1 = 按原厂的 Image.gz-dtb 布局打包：内核段 = gzip(Image) + 裸 FDT。
# 这台 msm8937 的 LK 解压 gzip 流后紧接着找 FDT 魔数，独立 dtb 段它不认。
BOOT_APPEND_DTB ?= 1
# 1 = dtb 段打包成 QCDT 表；默认按 AOSP 约定放裸 FDT
BOOT_QCDT ?= 0
# 真机打包用的原厂 boot.img（继承 page_size/地址/cmdline）与设备树
BOOT_TEMPLATE ?=
BOOT_DTB ?=
# 主机工具：直接 rustc 编译。用 cargo 会继承仓库根的 build-std（给自定义
# 目标准备的），在主机三元组上会把 core/alloc 从源码编一遍再撞上预编译
# std（E0152 duplicate lang item）。
MKBootimg    := tools/mkbootimg
MKBootimgBin := $(MKBootimg)/target/mkbootimg

.PHONY: all user glibc-hello check build release run debug selftest ipc-selftest test linux-compat bench version-check fmt lint clean aarch64 aarch64-run aarch64-test aarch64-bootimg aarch64-probe-bootimg mkbootimg mkbootimg-test c-kernel c-run c-test

all: build

## 构建用户态程序（user/ 独立包）。
## 内核用 include_bytes! 把它的产物嵌进 ramdisk，所以内核的任何构建/检查
## 都必须先跑这一步，否则内核编译会因找不到文件而失败。
user:
	cd user && cargo build --release

## Linux ABI 验收程序：用**主机 gcc** 静态链接真实 glibc。
##
## hello 只验证启动面（auxv/TLS/brk/mmap）；filetest 验证内核 VFS + fd 表
## （open/read/fstat/isatty/opendir/readdir/close）。
##
## 基址必须是 0x20000000（512 MiB）：静态 glibc 是 32 位小代码模型，
## 链接地址必须落在 4 GiB 以下（R_X86_64_32 绝对重定位），同时又要避开
## 内核镜像所在的低端地址。内核只按 PT_LOAD 建立映射，不做重定位，
## 因此这里的链接地址就是运行地址。
glibc-hello:
	@mkdir -p target/linux
	gcc -static -no-pie -O2 -s -Wl,-Ttext-segment=0x20000000 \
		-o target/linux/glibc-hello user/glibc/hello.c
	gcc -static -no-pie -O2 -s -Wl,-Ttext-segment=0x20000000 \
		-o target/linux/glibc-filetest user/glibc/filetest.c
	@ls -l target/linux/glibc-hello target/linux/glibc-filetest

## 类型检查（最快的内环反馈）
check: user
	cargo check --target $(TARGET)

## 构建可启动镜像
build: user
	cargo bootimage

## 构建 release 镜像
release: user
	cargo bootimage --release

## QEMU 启动（runner 由 .cargo/config.toml 指定为 bootimage runner）
run: user
	cargo run

## 带 GDB 服务端启动（另开终端用 gdb 连 :1234）
debug: user
	cargo run -- -s -S

## 抢占自检：两个从不主动让出的忙循环线程（见 src/task/selftest.rs）
##
## `touch src/main.rs`：cargo 在本工程（自定义 target + build-std）下切换
## feature 时可能误判内核为「无变更」而复用上一个产物，导致跑的不是本次
## 指定特性对应的镜像。touch 只让本包重编，依赖与 bootloader 仍走缓存。
selftest: user
	touch src/main.rs
	cargo run --features preempt-selftest

## IPC/同步自检：注册表、阻塞通道、超时、睡眠式 Mutex、零拷贝（见 src/ipc/selftest.rs）
ipc-selftest: user
	touch src/main.rs
	cargo run --features ipc-selftest

## 无头 QEMU 集成测试：启动内核、注入按键、断言串口输出（见 tests/integration.sh）
test: user
	touch src/main.rs
	cargo bootimage
	bash tests/integration.sh

## Linux ABI 验收：主机 gcc 静态链接的 glibc 程序在 ring3 跑通
## （syscall 指令 + Linux 编号 + TLS + brk/mmap，见 src/linux/）
linux-compat: glibc-hello user
	touch src/main.rs
	cargo bootimage --features linux-compat
	bash tests/linux-compat.sh

## 微基准：syscall 往返、上下文切换与 agent 指令吞吐（见 src/task/bench.rs、src/agent/bench.rs）
##
## 用 release 镜像测：debug 构建的边界检查与未内联会让数字失真一个数量级。
bench: user
	touch src/main.rs
	cargo bootimage --release --features bench
	bash tests/bench.sh target/x86_64-blog_os/release/bootimage-MHK_kernel.bin

## AArch64 引导内核：编译后转成 arm64 Linux Image（带 64 字节 Image 头）。
##
## 用的是 rustup 已安装的 aarch64-unknown-none 标准库，不需要 build-std。
## 真机要按 boot image 的 kernel_addr 链接：make aarch64 AARCH64_LD=link-phone.ld
aarch64:
	# 链接脚本变化 cargo 感知不到，强制重编这个小 crate
	@touch $(AARCH64_DIR)/src/main.rs
	cd $(AARCH64_DIR) && RUSTFLAGS='$(AARCH64_RUSTFLAGS)' cargo build --release \
		$(if $(AARCH64_FEATURES),--features "$(AARCH64_FEATURES)")
	$(LLVM_OBJCOPY) -O binary $(AARCH64_ELF) $(AARCH64_IMG)
	@cur=$$(stat -c%s $(AARCH64_IMG)); \
	if [ $$cur -lt $(AARCH64_IMG_PAD) ]; then \
		truncate -s $(AARCH64_IMG_PAD) $(AARCH64_IMG); \
		echo "  补齐 $$cur -> $(AARCH64_IMG_PAD) 字节（给 LK 摆放设备树留位）"; \
	fi
	@ls -l $(AARCH64_IMG)

## QEMU virt 启动（退出：Ctrl-A X）
aarch64-run: aarch64
	qemu-system-aarch64 -M virt -cpu cortex-a53 -m 1G -nographic -kernel $(AARCH64_IMG)

## 无头引导断言：EL1、MMU、generic timer、BRK 异常闭环、进入 idle
aarch64-test: aarch64
	bash tests/aarch64-boot.sh $(AARCH64_IMG)

## 打 Android boot image（真机 `fastboot boot` 用）：
##   make aarch64-bootimg BOOT_TEMPLATE=stock-boot.img BOOT_DTB=fdt.dtb
## 模板提供 page_size、kernel/ramdisk/tags 地址与 cmdline；设备树单独给（这台
## 机器的 boot 分区里没有 DTB，DTB 来自 bootloader 自己的分区）。
## 内部强制用 link-phone.ld 链接（基址 = kernel_addr），并默认打开真机串口后端。
aarch64-bootimg:
	@test -n "$(BOOT_TEMPLATE)" || { \
		echo "用法：make aarch64-bootimg BOOT_TEMPLATE=/path/to/stock-boot.img BOOT_DTB=/path/to/fdt.dtb"; exit 1; }
	@test -n "$(BOOT_DTB)" || { \
		echo "缺少 BOOT_DTB：从手机 /sys/firmware/fdt 取一份（adb exec-out cat /sys/firmware/fdt > fdt.dtb）"; exit 1; }
	# 这台 LK 的 `fastboot boot` 按 header v2 的 dtb_size/dtb_addr 判断有没有设备树，
	# v0 头会直接报 "dtb not found"；dtb 段按 AOSP 约定放裸 FDT（BOOT_QCDT=1 改回 QCDT 表）。
	$(MAKE) aarch64 AARCH64_LD=link-phone.ld \
		AARCH64_FEATURES="$(if $(strip $(AARCH64_FEATURES)),$(AARCH64_FEATURES),uart-dm)"
	$(MAKE) mkbootimg
	$(MKBootimgBin) \
		--kernel $(abspath $(AARCH64_IMG)) \
		--template $(abspath $(BOOT_TEMPLATE)) \
		--dtb $(abspath $(BOOT_DTB)) \
		--header-version $(BOOT_HEADER_VERSION) \
		$(if $(filter 1,$(BOOT_APPEND_DTB)),--append-dtb,) \
		$(if $(filter 1,$(BOOT_QCDT)),,--no-qcdt) \
		--no-ramdisk \
		--output $(abspath $(AARCH64_DIR)/target/$(BOOT_OUT))
	@ls -l $(AARCH64_DIR)/target/$(BOOT_OUT)

## 最小探针镜像（feature = probe）：不做 MMU/显示/串口，3 秒后 PSCI 复位。
## 用于区分「LK 没把控制权交给内核」与「内核跑了但屏幕没亮」：
## 看到设备自动重启回 Android，就说明内核确实执行了。
aarch64-probe-bootimg:
	$(MAKE) aarch64-bootimg AARCH64_FEATURES="probe uart-dm" BOOT_OUT=mhk-probe-boot.img

## 主机工具 mkbootimg（Rust 实现，不依赖 python）
mkbootimg:
	@mkdir -p $(MKBootimg)/target
	rustc -O --edition 2024 -o $(MKBootimgBin) $(MKBootimg)/src/main.rs
	@echo "  已生成 $(MKBootimgBin)"

## 主机工具自检（boot image 头往返 + 最小 ramdisk）
mkbootimg-test:
	@mkdir -p $(MKBootimg)/target
	rustc --test -O --edition 2024 -o $(MKBootimg)/target/mkbootimg-test $(MKBootimg)/src/main.rs
	$(MKBootimg)/target/mkbootimg-test

## 版本一致性校验：内核/用户 Cargo.toml、Cargo.lock、三份 README、CHANGELOG
## 必须指向同一个版本号。发布 tag（vX.Y.Z）与 Cargo.toml 的比较在 CI 里做。
version-check:
	@echo "版本：$(VERSION)"
	@set -e; \
	check() { grep -q -- "$$1" "$$2" || { echo "  ✗ $$2 缺少：$$1"; exit 1; }; echo "  ✓ $$2"; }; \
	check "^version = \"$(VERSION)\"" Cargo.toml; \
	check "^version = \"$(VERSION)\"" user/Cargo.toml; \
	check "^version = \"$(VERSION)\"" aarch64/Cargo.toml; \
	grep -A2 '^name = "MHK_kernel"' Cargo.lock | grep -q "version = \"$(VERSION)\"" \
		|| { echo "  ✗ Cargo.lock: MHK_kernel 不是 $(VERSION)（先跑一次 cargo check）"; exit 1; }; \
	echo "  ✓ Cargo.lock"; \
	grep -A2 '^name = "mhk_user"' user/Cargo.lock | grep -q "version = \"$(VERSION)\"" \
		|| { echo "  ✗ user/Cargo.lock: mhk_user 不是 $(VERSION)"; exit 1; }; \
	echo "  ✓ user/Cargo.lock"; \
	for f in README.md README.en.md README.ru.md; do check "$(VERSION)" "$$f"; done; \
	check "^## \[$(VERSION)\]" CHANGELOG.md; \
	echo "版本一致性校验通过"

## 格式检查（内核 + 用户程序 + AArch64 引导内核 + 主机工具）
fmt:
	cargo fmt --all -- --check
	cd user && cargo fmt -- --check
	cd $(AARCH64_DIR) && cargo fmt -- --check
	rustfmt --check --edition 2024 $(MKBootimg)/src/main.rs

## Clippy（警告视为错误；内核 + 用户程序 + AArch64 引导内核）
## 主机工具是单个 rustc 文件，用 -D warnings 编译一遍即可
lint: user
	cargo clippy --target $(TARGET) -- -D warnings
	cd user && cargo clippy --release -- -D warnings
	cd $(AARCH64_DIR) && cargo clippy --release -- -D warnings
	@mkdir -p $(MKBootimg)/target
	rustc -O --edition 2024 -D warnings -o $(MKBootimg)/target/lint-check $(MKBootimg)/src/main.rs

## C 内核（kernel-c/，x86_64）：与 Rust 主线并存的独立构建系统
##
## 引导走 Multiboot1 + 两层结构（ELF32 加载器切长模式 → 0x200000 的 64 位 blob），
## 不依赖外部 bootloader。当前进度：内存管理、中断与异常、抢占调度、ring3 系统调用。
c-kernel:
	$(MAKE) -C kernel-c kernel

c-run:
	$(MAKE) -C kernel-c run

c-test:
	$(MAKE) -C kernel-c test

clean:
	cargo clean
	cd user && cargo clean
	cd $(AARCH64_DIR) && cargo clean
	rm -rf $(MKBootimg)/target
	$(MAKE) -C kernel-c clean
