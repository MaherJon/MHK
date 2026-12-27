#!/usr/bin/env bash
# MHK AArch64 引导断言：在 QEMU `virt` 上启动 mhk_aarch64，断言串口输出。
#
# 断言的是「真的跑起来了」而不是「编译过了」：
#   1. 跑在 EL1（不是复位默认的 EL3/EL2）
#   2. MMU 初始化后 SCTLR_EL1.M 为 1
#   3. generic timer 频率非零且计数在前进
#   4. BRK 异常能被向量表捕获、且 eret 正确回到下一条指令
#
# 用法：bash tests/aarch64-boot.sh [raw Image 路径]
# 环境变量：BOOT_TIMEOUT（等待启动秒数，默认 60）
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE=${1:-$ROOT/aarch64/target/aarch64-unknown-none/release/mhk_aarch64.img}
BOOT_TIMEOUT=${BOOT_TIMEOUT:-60}
LOG=$(mktemp /tmp/mhk-aarch64-XXXXXX.log)
FAILURES=0
QEMU_PID=

cleanup() {
    [[ -n "$QEMU_PID" ]] && kill "$QEMU_PID" 2>/dev/null
    rm -f "$LOG"
}
trap cleanup EXIT

if [[ ! -f "$IMAGE" ]]; then
    echo "缺少镜像：$IMAGE（先执行 make aarch64）" >&2
    exit 1
fi
if ! command -v qemu-system-aarch64 >/dev/null; then
    echo "缺少 qemu-system-aarch64（Debian: apt install qemu-system-arm）" >&2
    exit 1
fi

qemu-system-aarch64 \
    -M virt -cpu cortex-a53 -m 1G \
    -display none -monitor none \
    -serial "file:$LOG" \
    -kernel "$IMAGE" &
QEMU_PID=$!

# 等到最后一条标记出现（或超时）；内核最后停在 wfe 循环里，不会自己退出
for _ in $(seq 1 "$BOOT_TIMEOUT"); do
    grep -q 'idling in wfe loop' "$LOG" 2>/dev/null && break
    sleep 1
done

expect() {
    if grep -q -- "$1" "$LOG"; then
        echo "  ✓ $2"
    else
        echo "  ✗ $2（缺少：$1）"
        FAILURES=$((FAILURES + 1))
    fi
}

echo "MHK aarch64 boot log:"
sed 's/^/    /' "$LOG"
echo

expect 'MHK microkernel (aarch64) booting' '内核入口执行'
expect 'running at EL1' '运行在 EL1'
expect 'mmu: on' 'MMU 已开启'
expect 'fdt: memory 0x40000000' '设备树内存布局（/memory）'
expect 'fdt: stdout-path' '设备树串口（/chosen）'
expect 'timer: [0-9]* Hz' 'generic timer 频率有效'
expect 'brk round-trip ok' 'BRK 异常闭环'
expect 'fb: rasterizer selftest ok' '帧缓冲光栅化自检'
expect 'kernel alive' '自检通过（随后由 PSCI 自保复位）'

if [[ $FAILURES -ne 0 ]]; then
    echo "aarch64 引导断言失败：$FAILURES 项" >&2
    exit 1
fi
echo "aarch64 引导断言通过"
