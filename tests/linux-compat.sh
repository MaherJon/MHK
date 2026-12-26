#!/usr/bin/env bash
# Linux ABI 兼容性验收（无头 QEMU）。
#
# 验收物是**主机 gcc 静态链接的真实 glibc 程序**（target/linux/glibc-hello）：
# 它走 `syscall` 指令 + Linux 系统调用编号，依赖 auxv、TLS（FS 基址）、brk
# 与匿名 mmap。断言串口里出现它的输出与正常退出，并拒绝任何未知系统调用、
# 异常与 panic —— 兼容层不允许靠「吞掉错误」蒙混过关。
#
# 用法：bash tests/linux-compat.sh [bootimage 路径]
# 环境变量：BOOT_TIMEOUT（等待启动的秒数，默认 180）
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE=${1:-$ROOT/target/x86_64-blog_os/debug/bootimage-MHK_kernel.bin}
BOOT_TIMEOUT=${BOOT_TIMEOUT:-180}
LOG=$(mktemp /tmp/mhk-linux-XXXXXX.log)
FAILURES=0
QEMU_PID=

cleanup() {
    [[ -n "$QEMU_PID" ]] && kill "$QEMU_PID" 2>/dev/null
    rm -f "$LOG"
}
trap cleanup EXIT

if [[ ! -f "$IMAGE" ]]; then
    echo "缺少可启动镜像：$IMAGE（先执行 make linux-compat）" >&2
    exit 1
fi
if ! command -v qemu-system-x86_64 >/dev/null; then
    echo "缺少 qemu-system-x86_64" >&2
    exit 1
fi

qemu-system-x86_64 \
    -drive format=raw,file="$IMAGE" \
    -display none -serial "file:$LOG" -monitor none -no-reboot &
QEMU_PID=$!

wait_for() {
    local pattern=$1 limit=${2:-$BOOT_TIMEOUT} start=$SECONDS
    while (( SECONDS - start < limit )); do
        if grep -qF -- "$pattern" "$LOG" 2>/dev/null; then
            return 0
        fi
        sleep 0.2
    done
    return 1
}

expect() {
    local pattern=$1 desc=$2
    if grep -qF -- "$pattern" "$LOG" 2>/dev/null; then
        echo "  ok   $desc"
    else
        echo "  FAIL $desc"
        echo "       串口输出缺少：$pattern"
        FAILURES=$((FAILURES + 1))
    fi
}

reject() {
    local pattern=$1 desc=$2
    if grep -qF -- "$pattern" "$LOG" 2>/dev/null; then
        echo "  FAIL $desc"
        echo "       串口输出出现了：$pattern"
        FAILURES=$((FAILURES + 1))
    else
        echo "  ok   $desc"
    fi
}

echo "[1/2] 等待 glibc 程序的输出（Linux ABI 装载 + 启动）"
if ! wait_for "hello from glibc"; then
    echo "  FAIL ${BOOT_TIMEOUT}s 内没有等到 glibc 输出，串口尾部：" >&2
    tail -n 30 "$LOG" >&2
    exit 1
fi
expect "linux ABI ready" "Linux ABI 初始化（syscall/LSTAR/SFMASK）"
expect "low user base 0x10000000" "低地址用户区对用户程序开放"
expect "linux process 3: brk starts at" "按 Linux 约定为进程登记 brk 起点"
expect "hello from glibc (pid=3)" "glibc printf 的输出（stdio + write 系统调用）"

echo "[2/2] 退出与错误面"
if ! wait_for "exited from ring3 with code 0" 60; then
    echo "  FAIL glibc 程序没有正常退出，串口尾部：" >&2
    tail -n 30 "$LOG" >&2
    FAILURES=$((FAILURES + 1))
fi
expect "[linux] thread" "退出记录来自 Linux ABI 路径"
reject "[linux] unknown syscall" "没有未实现的系统调用"
reject "EXCEPTION:" "没有 CPU 异常"
reject "PANIC" "没有 panic"

if (( FAILURES > 0 )); then
    echo "Linux 兼容性测试失败：$FAILURES 项未通过" >&2
    exit 1
fi
echo "Linux 兼容性测试通过"
