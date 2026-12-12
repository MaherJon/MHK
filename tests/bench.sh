#!/usr/bin/env bash
# MHK 微基准：启动带 `bench` 特性的镜像，从串口抓取 [bench] 指标。
#
# 指标是 TSC 周期数（不假设主频），用于观察系统调用与上下文切换的量级。
# 用法：bash tests/bench.sh [bootimage 路径]
# 环境变量：BOOT_TIMEOUT（等待启动的秒数，默认 180）
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE=${1:-$ROOT/target/x86_64-blog_os/debug/bootimage-MHK_kernel.bin}
BOOT_TIMEOUT=${BOOT_TIMEOUT:-180}
LOG=$(mktemp /tmp/mhk-bench-XXXXXX.log)
QIN=

cleanup() {
    if [[ -n "$QIN" ]]; then
        printf 'quit\n' >&"$QIN" 2>/dev/null || true
    fi
    [[ -n "${QEMU_PID:-}" ]] && kill "$QEMU_PID" 2>/dev/null
    rm -f "$LOG"
}
trap cleanup EXIT

if [[ ! -f "$IMAGE" ]]; then
    echo "缺少可启动镜像：$IMAGE（先执行 make bench）" >&2
    exit 1
fi

coproc QEMU {
    exec qemu-system-x86_64 \
        -drive format=raw,file="$IMAGE" \
        -display none -serial "file:$LOG" -monitor stdio -no-reboot
}
QIN=${QEMU[1]}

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

if ! wait_for "[bench] done"; then
    echo "${BOOT_TIMEOUT}s 内基准没有跑完，串口尾部：" >&2
    tail -n 20 "$LOG" >&2
    exit 1
fi

# agent 基准跑在独立线程里，可能晚于 [bench] done 落盘
if ! wait_for "[bench] agent:" 60; then
    echo "agent 基准没有输出指标行，串口尾部：" >&2
    tail -n 20 "$LOG" >&2
    exit 1
fi

echo "基准结果（TSC 周期）："
grep -F "[bench]" "$LOG" | sed 's/^\[INFO \] /  /'

if ! grep -qF "[bench] context switch" "$LOG" || ! grep -qF "[bench] syscall" "$LOG"; then
    echo "基准缺少指标行" >&2
    exit 1
fi

# agent 运行时的两项指标：指令吞吐与量子调度开销
if ! grep -qF "[bench] agent:" "$LOG" || ! grep -qF "[bench] agent dispatch" "$LOG"; then
    echo "基准缺少 agent 指标行" >&2
    exit 1
fi
