# MHK（MAHE Kernel）开发入口
# 依赖：rust-toolchain.toml 指定的 nightly + cargo install bootimage --version '^0.10'

TARGET   := x86_64-blog_os.json

.PHONY: all check build release run debug selftest ipc-selftest fmt lint clean

all: build

## 类型检查（最快的内环反馈）
check:
	cargo check --target $(TARGET)

## 构建可启动镜像
build:
	cargo bootimage

## 构建 release 镜像
release:
	cargo bootimage --release

## QEMU 启动（runner 由 .cargo/config.toml 指定为 bootimage runner）
run:
	cargo run

## 带 GDB 服务端启动（另开终端用 gdb 连 :1234）
debug:
	cargo run -- -s -S

## 抢占自检：两个从不主动让出的忙循环线程（见 src/task/selftest.rs）
selftest:
	cargo run --features preempt-selftest

## IPC/同步自检：注册表、阻塞通道、超时、睡眠式 Mutex、零拷贝（见 src/ipc/selftest.rs）
ipc-selftest:
	cargo run --features ipc-selftest

## 格式检查
fmt:
	cargo fmt --all -- --check

## Clippy（警告视为错误）
lint:
	cargo clippy --target $(TARGET) -- -D warnings

clean:
	cargo clean
