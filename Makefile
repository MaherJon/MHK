# MHK（MAHE Kernel）开发入口
# 依赖：rust-toolchain.toml 指定的 nightly + cargo install bootimage --version '^0.10'

TARGET   := x86_64-blog_os.json
VERSION  := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)

.PHONY: all user glibc-hello check build release run debug selftest ipc-selftest test linux-compat bench version-check fmt lint clean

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

## 版本一致性校验：内核/用户 Cargo.toml、Cargo.lock、三份 README、CHANGELOG
## 必须指向同一个版本号。发布 tag（vX.Y.Z）与 Cargo.toml 的比较在 CI 里做。
version-check:
	@echo "版本：$(VERSION)"
	@set -e; \
	check() { grep -q -- "$$1" "$$2" || { echo "  ✗ $$2 缺少：$$1"; exit 1; }; echo "  ✓ $$2"; }; \
	check "^version = \"$(VERSION)\"" Cargo.toml; \
	check "^version = \"$(VERSION)\"" user/Cargo.toml; \
	grep -A2 '^name = "MHK_kernel"' Cargo.lock | grep -q "version = \"$(VERSION)\"" \
		|| { echo "  ✗ Cargo.lock: MHK_kernel 不是 $(VERSION)（先跑一次 cargo check）"; exit 1; }; \
	echo "  ✓ Cargo.lock"; \
	grep -A2 '^name = "mhk_user"' user/Cargo.lock | grep -q "version = \"$(VERSION)\"" \
		|| { echo "  ✗ user/Cargo.lock: mhk_user 不是 $(VERSION)"; exit 1; }; \
	echo "  ✓ user/Cargo.lock"; \
	for f in README.md README.en.md README.ru.md; do check "$(VERSION)" "$$f"; done; \
	check "^## \[$(VERSION)\]" CHANGELOG.md; \
	echo "版本一致性校验通过"

## 格式检查（内核 + 用户程序两个 workspace）
fmt:
	cargo fmt --all -- --check
	cd user && cargo fmt -- --check

## Clippy（警告视为错误；内核 + 用户程序）
lint: user
	cargo clippy --target $(TARGET) -- -D warnings
	cd user && cargo clippy --release -- -D warnings

clean:
	cargo clean
	cd user && cargo clean
