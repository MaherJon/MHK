# MHK（MAHE Kernel）

MAHE 品牌的 x86_64 微内核，纯 Rust 实现（`no_std`）。设计目标：内核只保留
地址空间、线程、IPC 三件事，其余能力（控制台、驱动、文件系统）以服务形式
运行在消息循环上。

当前阶段：**内核线程级微内核**——服务已按「消息循环 + 阻塞唤醒」运行，IPC 具备
命名注册表、权限位、定时收发与共享帧零拷贝载荷，调度为**抢占式**（时钟/键盘中断
收尾处完成切换），但所有代码仍在 ring0；用户态进程见 [路线图](#路线图)。

## 架构

| 模块 | 职责 |
|---|---|
| `src/arch` | GDT/TSS、IDT 与异常、8259 PIC、上下文切换（`global_asm`） |
| `src/memory` | 位图物理帧分配、页表（`OffsetPageTable`）、可增长内核堆、`AddressSpace` |
| `src/sync` | ticket 自旋锁（含 `lock_irqsave`）、通用等待队列、睡眠式 Mutex |
| `src/task` | 内核线程对象、轮转调度器、阻塞/唤醒、定时等待（睡眠队列） |
| `src/ipc` | 有界消息通道（阻塞/定时收发）、命名注册表与权限位、共享帧零拷贝载荷 |
| `src/server` | 内核服务（示例：console-server） |
| `src/utils` | VGA + 串口日志、panic 输出 |

启动顺序：日志 → GDT/IDT/PIC → 帧分配/页表/堆 → 任务子系统 → 服务注册并
spawn 为线程 → IPC 自检消息 → idle 主循环（`check_resched` + `hlt`）。

### 同步与 IPC 约定

- **锁的分工**：`SpinLock` 只用于「关中断 + 几条指令」的短临界区；`Mutex`
  获取失败时把线程挂进等待队列（可跨 `yield_now`、跨 IPC 长持锁），
  中断上下文禁止使用 `Mutex`（挂起后无人调度）。
- **不丢唤醒**：等待者「先登记、再复查条件」；唤醒方先置状态再唤醒。
  若 `wake` 早于 `block_current` 到达，调度器用 `pending_wakes` 记账。
- **定时等待**：`Channel::receive_timeout` / `send_timeout` 在挂起前同时
  登记通道等待队列与调度器睡眠截止节拍，任一先到都能唤醒；
  时钟中断在 `tick` 中把到期线程搬回就绪队列。
- **服务发现**：任务不直接持有别人的通道，而是按名字 `connect`，
  由注册表校验 `SEND`/`RECV` 权限位；消息自带 `sender` 标识发送方。
- **零拷贝**：小消息用 `Payload::Inline`（随消息复制）；大消息用
  `Payload::Shared`——发送方申请一块 4 KiB 物理帧、写完内容后只投递
  引用计数句柄，接收方读的是同一块内存，最后一个句柄释放时帧归还。
  共享帧块单帧一块（位图分配器不保证连续），更大载荷由调用方分块链式发送。

## 快速开始

前置：`rustup`、`qemu-system-x86_64`、`git`。

```bash
rustup toolchain install                                   # 读取 rust-toolchain.toml
cargo install bootimage --version '^0.10'                  # 生成可启动镜像所需
make run                                                    # 构建并在 QEMU 中启动
```

常用命令（见 [Makefile](Makefile)）：

| 命令 | 作用 |
|---|---|
| `make check` | `cargo check`，最快的类型检查 |
| `make build` / `make release` | 构建 debug / release 可启动镜像 |
| `make run` | QEMU 启动 |
| `make debug` | QEMU 以 GDB 服务端启动（`-s -S`） |
| `make selftest` | 启动两个忙循环线程，验证中断内抢占 |
| `make ipc-selftest` | 验证注册表/阻塞通道/超时/睡眠式 Mutex |
| `make fmt` / `make lint` | 格式检查 / Clippy |

串口日志：QEMU 下内核日志同时输出到 VGA 文本缓冲与 COM1。

## 目录结构

```text
src/
  arch/x86_64/   gdt.rs idt.rs interrupts.rs context.rs
  memory/        frame_allocator.rs paging.rs heap.rs
  task/          thread.rs scheduler.rs selftest.rs
  ipc/           channel.rs registry.rs shared.rs selftest.rs
  sync/          spinlock.rs waitqueue.rs mutex.rs
  server/        console_server.rs
  utils/         logger.rs panic.rs
x86_64-blog_os.json   目标规格（no_std、软浮点、关闭 redzone）
.cargo/config.toml    build-std、json target、QEMU runner
```

## 路线图

- [x] **P0 工程基线**：可复现构建、Makefile、CI、品牌统一为 MHK
- [x] **P1a 中断内抢占**：时钟/键盘中断收尾处切换，`Context` 保存 RFLAGS 保证 IF 状态正确
- [x] **P1b 调度收尾**：退出线程回收队列（锁外释放、关中断贯穿登记与切换）、每线程内核栈顶写入 TSS `RSP0`
- [x] **P2a IPC/同步**：通用等待队列、睡眠式 Mutex、通道命名注册表与权限位、定时收发
- [x] **P2b 零拷贝**：共享帧块 + 引用计数句柄式消息（大载荷不复制字节）
- [ ] **P3 用户态**：ring3 段与 SYSCALL、ELF + ramdisk、进程对象、console 服务下沉
- [ ] **P4 可观测/生态**：帧缓冲终端、init/shell、QEMU 集成测试与基准

## 许可证

本项目以 GNU General Public License v3.0（GPL-3.0-only）授权，详见 [LICENSE](LICENSE)。
