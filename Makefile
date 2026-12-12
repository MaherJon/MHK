# MHK（MAHE Kernel）开发入口
# 依赖：rust-toolchain.toml 指定的 nightly + cargo install bootimage --version '^0.10'

TARGET   := x86_64-blog_os.json

.PHONY: all user check build release run debug selftest ipc-selftest fmt lint clean

all: build

## 构建用户态程序（user/ 独立包）。
## 内核用 include_bytes! 把它的产物嵌进 ramdisk，所以内核的任何构建/检查
## 都必须先跑这一步，否则内核编译会因找不到文件而失败。
user:
	cd user && cargo build --release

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
selftest: user
	cargo run --features preempt-selftest

## IPC/同步自检：注册表、阻塞通道、超时、睡眠式 Mutex、零拷贝（见 src/ipc/selftest.rs）
ipc-selftest: user
	cargo run --features ipc-selftest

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
