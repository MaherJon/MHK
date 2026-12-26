#!/usr/bin/env bash
# MHK 无头集成测试。
#
# 启动 QEMU（无显示、串口写文件），通过 monitor 注入按键驱动 shell，再断言
# 串口输出里的关键标记：帧缓冲终端、ring3 陷入、IPC 消息、内核态 agent
# 运行时（自检/演示/定时唤醒/控制面列表）、shell 的 ps 与 spawn。
# 全部通过返回 0。
#
# 用法：bash tests/integration.sh [bootimage 路径]
# 环境变量：BOOT_TIMEOUT（等待启动的秒数，默认 180，便于 CI 的 TCG 慢速启动）
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE=${1:-$ROOT/target/x86_64-blog_os/debug/bootimage-MHK_kernel.bin}
BOOT_TIMEOUT=${BOOT_TIMEOUT:-180}
LOG=$(mktemp /tmp/mhk-integration-XXXXXX.log)
FAILURES=0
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
    echo "缺少可启动镜像：$IMAGE（先执行 make build）" >&2
    exit 1
fi
if ! command -v qemu-system-x86_64 >/dev/null; then
    echo "缺少 qemu-system-x86_64" >&2
    exit 1
fi

# 串口写文件、monitor 走 coproc 管道；进程退出时由 trap 收尾
coproc QEMU {
    exec qemu-system-x86_64 \
        -drive format=raw,file="$IMAGE" \
        -display none -serial "file:$LOG" -monitor stdio -no-reboot
}
QIN=${QEMU[1]}

# 等待串口日志出现某个固定字符串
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

# 断言串口日志包含某个固定字符串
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

# 断言串口日志**不**包含某个固定字符串（用于「不应出现错误标记」）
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

# 先用 QEMU monitor 的 sendkey 逐字敲入一行，再敲回车
type_line() {
    local text=$1 i key
    for (( i = 0; i < ${#text}; i++ )); do
        key=${text:i:1}
        case $key in
            ' ') key=spc ;;
            '/') key=slash ;;
            '.') key=dot ;;
        esac
        printf 'sendkey %s\n' "$key" >&"$QIN"
        sleep 0.12
    done
    printf 'sendkey ret\n' >&"$QIN"
    sleep 0.6
}

echo "[1/5] 等待 shell 提示符（帧缓冲终端 / ring3 用户进程）"
if ! wait_for "MHK>"; then
    echo "  FAIL ${BOOT_TIMEOUT}s 内没有出现 shell 提示符，串口尾部：" >&2
    tail -n 20 "$LOG" >&2
    exit 1
fi
expect "[fb] terminal ready" "帧缓冲终端就绪"
expect "cs=0x1b (ring 3)" "系统调用来自 ring3"
expect "[console-user] message, 29 bytes: Hello World (via IPC channel)" "IPC 消息到达用户态控制台"
expect "[console-user] message, 4096 bytes: zero-copy payload" "共享帧零拷贝载荷到达用户态"
expect "[shell] init process running in ring3, pid 2" "shell 作为用户态 init 启动"

echo "[2/5] 内核态 agent 运行时（自检 / 演示 / 定时唤醒）"
expect "[agent] runtime ready (kernel-space, no userspace dependency)" "agent 运行时在内核态就绪"
expect "[agent] selftest: 14/14 checks passed" "内核态 agent 自检全部通过"
if ! wait_for "[agent] demo done:" 60; then
    echo "  FAIL agent 演示没有跑完" >&2
    FAILURES=$((FAILURES + 1))
fi
expect "[agent] collector#3 emit 14" "agent 之间的消息传递与计算"
expect "[agent] worker#4 halted (code 0" "worker 收到关停信号后正常结束"
if ! wait_for "[agent] pulse#5 emit" 90; then
    echo "  FAIL pulse agent 没有按周期唤醒" >&2
    FAILURES=$((FAILURES + 1))
else
    echo "  ok   pulse agent 定时唤醒（Sleep 指令 + 时钟中断）"
fi
reject "FAILED" "自检没有失败项"
reject "[agent] fault" "agent 没有故障终止"
reject "PANIC" "内核没有 panic"

echo "[3/5] 注入按键：ps / agents"
type_line "ps"
if ! wait_for "2 shell" 30; then
    echo "  FAIL ps 没有列出进程表" >&2
    FAILURES=$((FAILURES + 1))
fi
expect "pid name" "ps 表头"
expect "1 console" "ps 列出控制台服务进程"
expect "2 shell" "ps 列出 shell 进程"

type_line "agents"
if ! wait_for "id name state pc" 30; then
    echo "  FAIL agents 没有返回 agent 列表" >&2
    FAILURES=$((FAILURES + 1))
fi
expect "id name state pc" "agents 表头"
expect "pulse" "agents 列出定时唤醒的 pulse agent"

echo "[4/5] 注入按键：spawn hello"
type_line "spawn hello"
if ! wait_for "exited from ring3 with code 0" 60; then
    echo "  FAIL hello 没有按预期退出" >&2
    FAILURES=$((FAILURES + 1))
fi
expect 'spawned `hello` as pid 3' "spawn 返回新进程 pid"
expect "[hello] started in ring3, pid 3" "hello 在自己的地址空间里运行"
expect "exited from ring3 with code 0" "hello 以退出码 0 结束"

echo "[5/5] 注入按键：ls / cat（内核 VFS + fd 表，Linux ABI）"
type_line "ls /etc"
if ! wait_for "ls /etc:" 30; then
    echo "  FAIL ls 没有列出目录" >&2
    FAILURES=$((FAILURES + 1))
fi
expect "  motd" "ls 通过 getdents64 列出 /etc/motd"

type_line "cat /etc/motd"
if ! wait_for "Welcome to MHK (MAHE Kernel)." 30; then
    echo "  FAIL cat 没有输出文件内容" >&2
    FAILURES=$((FAILURES + 1))
fi
expect "read-only ramfs" "cat 读出的内容来自内核 ramfs"
reject "ls: cannot open directory" "ls 没有打开失败"
reject "cat: cannot open file" "cat 没有打开失败"

if (( FAILURES > 0 )); then
    echo "集成测试失败：$FAILURES 项未通过" >&2
    exit 1
fi
echo "集成测试通过"
