# MHK（MAHE Kernel）

MAHE 品牌的 x86_64 微内核，纯 Rust 实现（`no_std`）。设计目标：内核只保留
地址空间、线程、IPC 三件事，其余能力（控制台、驱动、文件系统）以服务形式
运行在消息循环上。

当前阶段：**内核线程级微内核**——服务已按「消息循环 + 阻塞唤醒」运行，调度为
**抢占式**（时钟/键盘中断收尾处完成切换），但所有代码仍在 ring0；用户态进程见
[路线图](#路线图)。

## 架构

| 模块 | 职责 |
|---|---|
| `src/arch` | GDT/TSS、IDT 与异常、8259 PIC、上下文切换（`global_asm`） |
| `src/memory` | 位图物理帧分配、页表（`OffsetPageTable`）、可增长内核堆、`AddressSpace` |
| `src/sync` | ticket 自旋锁，含 `lock_irqsave` |
| `src/task` | 内核线程对象、轮转调度器、阻塞/唤醒 |
| `src/ipc` | 有界消息通道（阻塞式 send/receive） |
| `src/server` | 内核服务（示例：console-server） |
| `src/utils` | VGA + 串口日志、panic 输出 |

启动顺序：日志 → GDT/IDT/PIC → 帧分配/页表/堆 → 任务子系统 → 服务注册并
spawn 为线程 → IPC 自检消息 → idle 主循环（`check_resched` + `hlt`）。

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
| `make fmt` / `make lint` | 格式检查 / Clippy |

串口日志：QEMU 下内核日志同时输出到 VGA 文本缓冲与 COM1。

## 目录结构

```text
src/
  arch/x86_64/   gdt.rs idt.rs interrupts.rs context.rs
  memory/        frame_allocator.rs paging.rs heap.rs
  task/          thread.rs scheduler.rs
  ipc/           channel.rs
  sync/          spinlock.rs
  server/        console_server.rs
  utils/         logger.rs panic.rs
x86_64-blog_os.json   目标规格（no_std、软浮点、关闭 redzone）
.cargo/config.toml    build-std、json target、QEMU runner
```

## 路线图

- [x] **P0 工程基线**：可复现构建、Makefile、CI、品牌统一为 MHK
- [x] **P1a 中断内抢占**：时钟/键盘中断收尾处切换，`Context` 保存 RFLAGS 保证 IF 状态正确
- [x] **P1b 调度收尾**：退出线程回收队列（锁外释放、关中断贯穿登记与切换）、每线程内核栈顶写入 TSS `RSP0`
- [ ] **P2 IPC/同步**：通用等待队列、睡眠式 Mutex、通道命名注册表与超时、零拷贝
- [ ] **P3 用户态**：ring3 段与 SYSCALL、ELF + ramdisk、进程对象、console 服务下沉
- [ ] **P4 可观测/生态**：帧缓冲终端、init/shell、QEMU 集成测试与基准
