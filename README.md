# MHK（MAHE Kernel）

[中文](README.md) | [English](README.en.md) | [Русский](README.ru.md)

> 当前版本：**0.4.0** · 许可证：GPL-3.0-only · 平台：x86_64（`no_std`，纯 Rust）
> · AArch64 真机 bring-up（Redmi Note 5A / MSM8937，进行中）

MAHE 品牌的 x86_64 微内核。设计目标：内核只保留**地址空间、线程、IPC**这三件
不可回避的事，其余能力（控制台、驱动、文件系统）以服务形式运行在消息循环上。

从 0.2.0 起，内核还多了一项**内核态 agent 运行时**：agent 的调度、生命周期、
指令执行与状态维护全部下沉到内核里完成，即使一个用户程序都不启动，agent 的
全链路（创建 → 调度 → 执行 → 消息传递 → 阻塞/唤醒 → 终止/回收）也能独立跑完。

## 功能特性

- **微内核结构**：内核态只保留地址空间、线程、IPC 与 agent 运行时；控制在
  万行量级，服务之间只通过消息通信。
- **抢占式调度**：时钟/键盘中断收尾处完成真实上下文切换；`Context` 一并
  保存 `RFLAGS`，不会把「关中断」状态漏给下一个线程。
- **ring3 用户态**：`iretq` 降权进入用户态，`int 0x80` 陷入内核；每个进程一套
  独立 L4 页表，调度器切换前改写 CR3。
- **IPC 与同步**：有界消息通道（阻塞/定时收发）、命名注册表与权限位、
  共享帧零拷贝载荷、睡眠式 Mutex。
- **只读 VFS 与 fd 表**：编译期 ramfs（`/etc/motd`、`/readme.txt`、`/bin/*`、
  `/dev/{null,tty,console}`）与每进程 fd 表；Linux ABI 上 `open/read/fstat/
  getdents64` 直接可用，glibc 的 `opendir/readdir` 与 shell 的 `ls`/`cat`
  走同一条路径。
- **内核态 agent 运行时**：定长字节码 VM、agent 状态机、有界邮箱、时间片调度、
  生命周期 API（启动/挂起/恢复/终止/回收）、累计统计。
- **可观测性**：线性帧缓冲终端（VBE + 8x8 字体，VGA 文本回退）、串口全量日志、
  `ps` / `agents` 控制面、无头 QEMU 集成测试、微基准。
- **三语文档 + 发布门禁**：中/英/俄三份结构一致的 README，CI 覆盖构建、格式、
  Clippy、集成测试、基准、版本一致性与 tag 校验。

## 架构

| 模块 | 职责 |
|---|---|
| `src/arch` | GDT/TSS（含 ring3 段）、IDT 与异常、8259 PIC、上下文切换与 `iretq` 进入用户态（`global_asm`） |
| `src/memory` | 位图物理帧分配、页表（`OffsetPageTable`）、可增长内核堆、`AddressSpace`（按指定 L4 映射用户页） |
| `src/sync` | ticket 自旋锁（含 `lock_irqsave`）、通用等待队列、睡眠式 Mutex |
| `src/task` | 线程对象（内核/用户两种入口）、轮转调度器、阻塞/唤醒、定时等待（睡眠队列）、微基准 |
| `src/process` | 进程对象与注册表、ELF64 加载器、ramdisk（内嵌用户程序，按名字查找） |
| `src/vfs` | 只读 ramfs（编译期节点表、目录推导、路径规范化）与每进程 fd 表 |
| `src/ipc` | 有界消息通道（阻塞/定时收发）、命名注册表与权限位、共享帧零拷贝载荷 |
| `src/syscall` | `int 0x80` 汇编桩、寄存器帧、系统调用分发 |
| `src/agent` | **内核态 agent 运行时**：agent 对象/状态机、字节码 VM、agent 调度器、纯内核演示与基准 |
| `src/server` | 服务的内核侧登记（示例：console 的通道注册） |
| `src/utils` | 控制台设备层（串口 + 帧缓冲终端/VGA 回退）、VBE 模式设置、日志、panic 输出 |
| `user/` | 独立的用户态程序包（console 服务、shell/init、hello 示例）与 `fs/` 里的 ramfs 文本 |

启动顺序：日志 → GDT/IDT/PIC → 帧分配/页表/堆 → 帧缓冲终端 → 任务/进程子系统
→ **只读 VFS 与 fd 表** → **agent 运行时（自检 + 运行器线程）** → 服务注册
→ 装载 ramdisk 里的 console 与 shell（用户态 init）→ IPC 演示
→ **内核态 agent 演示** → idle 主循环（`check_resched` + `hlt`）。

## 内核态 agent 运行时

agent 与线程的本质区别在**现场**：线程的现场是栈，agent 的现场是
`pc + 8 个寄存器 + 邮箱`。后者天然可快照、可计数、可被内核在任意指令边界接管，
因此「挂起、迁移、统计、销毁」都只是几十字节的结构体操作，不需要保存/恢复栈帧。

| 关注点 | 实现 |
|---|---|
| 对象与状态机 | `src/agent/agent.rs`：`Agent`、`AgentId`、`AgentState`、`BlockKind` |
| 指令与执行引擎 | `src/agent/vm.rs`：定长 8 字节指令、20 条指令、量子执行 |
| 调度与生命周期 | `src/agent/sched.rs`：就绪队列、邮箱投递、运行器线程、统计 |
| 演示与驱动 | `src/agent/demo.rs`：三段纯内核字节码 + 有界等待的驱动线程 |
| 性能基准 | `src/agent/bench.rs`：指令吞吐与量子开销（`--features bench`） |

**状态机**：

```text
Created --start--> Ready --dispatch--> Running --+-- 时间片用完 --> Ready
                     ^                          +-- yield -------> Ready
                     |                          +-- recv/sleep ---> Blocked
                     |                          +-- halt ---------> Terminated
                     |                          +-- kill ---------> Terminated
                     +----resume----- Suspended <--suspend-- (Created/Ready/Blocked)
                                     Blocked --send--> Ready（仅等邮箱者）
```

**指令集**（每条 8 字节：`op:8 + a:8 + b:8 + imm:32`）：

| 指令 | 语义 | 指令 | 语义 |
|---|---|---|---|
| `nop` | 空操作 | `jmp imm` | `pc = imm` |
| `movi a, imm` | `r[a] = imm` | `jz a, imm` | `r[a] == 0` 时跳转 |
| `mov a, b` | `r[a] = r[b]` | `jnz a, imm` | `r[a] != 0` 时跳转 |
| `add/sub/mul` | 算术（回绕） | `emit a` | 把 `r[a]` 输出到控制台 |
| `and/or/xor` | 位运算 | `send a, imm` | 把 `r[a]` 发给 agent `imm` |
| `shl/shr` | 移位 | `recv a` | `r[a] = 邮箱取一条`（空则阻塞） |
| `yield` | 让出时间片 | `sleep imm` | 睡眠 `imm` 个时钟节拍 |
| `halt` | 结束（退出码 = `r0`） | | |

**调度与边界**：

- 运行器线程（`agent-runner`）是普通内核线程，参与抢占式轮转：每执行 8 个时间片
  主动 `yield` 一次，不会饿死用户态服务；
- 一个时间片 32 条指令；**执行量子时不持注册表锁**，期间到达的消息先进
  `deferred` 队列，量子结束后再投递——否则 agent 里的 `emit` 会与注册表锁嵌套；
- 全部资源有界：最多 64 个 agent、单程序 256 条指令、邮箱 32 条（溢出丢弃并计数），
  内核里没有不可控的内存增长来源；
- 日志一律在锁外输出（`log_line` 在关中断时走 `try_lock`，持锁打日志可能被丢弃）。

**纯内核演示**（启动即跑，不经过用户态）：

```text
[agent] runtime: kernel-space scheduler (quantum 32 instructions, 8 registers, mailbox cap 32, max 256 instructions/program)
[agent] selftest: 14/14 checks passed
[agent] spawned `collector` (id 3, 9 instructions, state created)
[agent] demo started (worker#4, collector#3, pulse#5)
[agent] collector#3 emit 14
[agent] worker#4 halted (code 0, 16 instructions)
[agent] demo done: 6 dispatches, 32 instructions, 5 messages (0 dropped), 2 halts, 0 faults, 1 live
```

`worker` 阻塞等消息、翻倍转发；`collector` 求和后结束；`pulse` 定时唤醒，前 3 次
输出后转为静默（仍保持定时唤醒，可在 `agents` 里看到它的阻塞状态）。
演示之后仍可通过 shell 的 `agents` 命令观察内核 agent 的实时状态。

## 用户态与系统调用

- **进入方式**：`iretq` 构造返回帧降权到 ring3（`arch::x86_64::usermode`），
  线程首次被调度时由其 trampoline 触发；`TSS.RSP0` 由调度器按线程内核栈写好。
- **陷入方式**：`int 0x80`（复用 IDT，门 DPL=3）。汇编桩完整保存 15 个通用寄存器
  后开中断再分发——否则 syscall 内的自旋锁会与「持锁被抢占」的线程单核死锁。
- **隔离**：每个进程一套 L4 页表；`AddressSpace::new` 复制内核高半区与低半区的
  内核表项，用户映射带 `USER_ACCESSIBLE`，因此不会被复制进别的进程；调度器在
  切换前改写 CR3。用户区间覆盖 `0x1000_0000..0x2000_0000_0000`（256 MiB~32 TiB）：
  低半区与内核共享上层页表，映射时按「写时克隆」把途经的 L3/L2/L1 表私有化，
  内核自己的页表不会被用户页污染。

| 号 | 调用 | 说明 |
|---|---|---|
| 0 | `write(ptr, len)` | 把用户内存写到日志（内核加 `[user]` 前缀） |
| 1 | `exit(code)` | 结束当前线程，回到调度器 |
| 2 | `ipc_recv(name, name_len, buf, cap)` | 从命名通道非阻塞收一条消息（载荷复制进用户缓冲区） |
| 3 | `wait(name, name_len)` | 挂起直到通道有消息 |
| 4 | `key_read()` | 非阻塞取一个已解码按键 |
| 5 | `yield()` | 主动让出 CPU |
| 6 | `wait_key()` | 挂起直到有按键到达（键盘中断唤醒） |
| 7 | `console_write(ptr, len)` | 原样写到控制台（屏幕 + 串口，无日志前缀） |
| 8 | `spawn(name, name_len)` | 按 ramdisk 名字启动用户程序，返回 pid |
| 9 | `ps(buf, cap)` | 把进程列表（`pid name` 每行）写进用户缓冲区 |
| 10 | `getpid()` | 取当前进程 pid |
| 11 | `agents(buf, cap)` | 把内核 agent 列表写进用户缓冲区（只读控制面） |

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
- **切换纪律**：`schedule()` / `block_current()` 从取调度器锁到完成
  `switch_context` 全程关中断——这段时间 `running` 已指向下一个线程但 CPU
  还站在当前栈上，若被抢占会让两个线程共用一套栈。

## Linux ABI 兼容（GCC / glibc）

本内核能直接运行**主机 gcc 静态链接的真实 glibc 程序**（`gcc -static -no-pie`），
而不是自己编的「兼容测试桩」。为此新增了与 `int 0x80` 并存的第二条陷入路径：

- **入口**：打开 `EFER.SCE`，`LSTAR` 指向 `linux_syscall_entry`，`SFMASK`
  清 `IF/TF/DF/AC/NT`。`syscall` 不切栈，入口把用户 `rsp` 存到全局、换成该
  线程的内核栈顶（调度器每次切换前写好）；返回走 `iretq` 而不是 `sysretq`
  （后者要求 GDT 里 user data 紧邻 STAR 基址 +8，收益不值这个约束）。
- **ABI**：Linux 编号 + 负 errno；参数为 `rdi, rsi, rdx, r10, r8, r9`。
  已实现 `read`/`write`/`writev`、`mmap`/`munmap`/`mprotect`、`brk`、
  `arch_prctl`（`FS` 基址 = 线程 TLS）、`clock_gettime`/`nanosleep`、
  `uname`/`getpid`/`gettid`、`rt_sig*`（记录但不投递）、`futex`（单线程直接放行）、
  `exit_group`，以及文件相关的 `openat`/`open`/`close`/`pread64`/`lseek`/
  `fstat`/`newfstatat`/`getdents64`/`dup*`/`fcntl`/`access`/`ioctl`/`getcwd`
  （落到内核 VFS 与进程 fd 表，见下一节）。
- **进程初始状态**：ELF 装载后按 Linux 约定铺栈——`argc/argv/envp` 与 `auxv`
  （`AT_PAGESZ`/`AT_PHDR`/`AT_PHENT`/`AT_PHNUM`/`AT_ENTRY`/`AT_RANDOM`/
  `AT_EXECFN`/`AT_PLATFORM`/`AT_CLKTCK` 等），进入 ring3 前清零通用寄存器
  （`execve` 语义，glibc 的 `_start` 依赖 `rdx == 0`）。
- **低地址装载**：32 位小代码模型的静态程序必须链接在 4 GiB 以下，因此
  `glibc-hello` 链接在 `0x2000_0000`（512 MiB），落在低地址用户区；页表隔离
  由「共享表写时克隆」保证（见上一节的隔离说明）。
- **SSE**：宿主 glibc 会生成 `movd`/`movaps`，内核启动时置 `CR4.OSFXSR |
  OSXMMEXCPT`、清 `CR0.EM/TS`，否则用户态 SSE 指令直接 #UD。

验收（`make linux-compat`，无头 QEMU）：

```text
[INFO ] vfs ready: read-only ramfs, 12 nodes, 32 fds per process
[INFO ] linux process 3: brk starts at 0x200ab000
[INFO ] glibc hello running via linux ABI (pid 3, image 672192 bytes)
[INFO ] glibc filetest running via linux ABI (pid 4, image 676288 bytes)
hello from glibc (pid=3)
filetest: /etc/motd regular=1 size=233
filetest: first line: Welcome to MHK (MAHE Kernel).
filetest: closed fd rejected with EBADF
filetest: stdout isatty=1
filetest: readdir /etc -> motd
filetest: readdir entries=1
filetest: missing path fd=-1 errno=2
[INFO ] [linux] thread 4 exited from ring3 with code 0
[INFO ] [linux] thread 5 exited from ring3 with code 0
```

脚本还断言串口里**不出现** `[linux] unknown syscall`、`EXCEPTION:` 与 `PANIC`
——兼容层不允许靠「吞掉错误」蒙混过关。尚未实现的部分（真正的信号投递、
`fork`/`execve`、可写文件系统）一律显式返回 `-ENOSYS`/`-EROFS`/`-ENOENT`。

## 文件系统与 fd 表（VFS）

0.4.0 的内核 VFS 是**只读 ramfs**，但它是真的文件系统而不是演示桩：

| 关注点 | 实现 |
|---|---|
| 节点表 | `src/vfs/mod.rs`：编译期常量表，内容是 `user/fs/*.txt`（`include_bytes!`）与 ramdisk 里的程序镜像 |
| 目录 | 不单独维护：父目录 = 路径去掉最后一段，因此 `/`、`/etc`、`/bin`、`/dev` 与文件表不可能不一致 |
| 路径 | 规范化 `.`、`..`、重复斜杠；没有 cwd，相对路径按根目录解释 |
| 设备 | `/dev/null`（读 EOF、写丢弃）、`/dev/tty` 与 `/dev/console`（读键盘、写控制台） |
| fd 表 | 每进程 `FdTable`（32 项），进程创建即安装 0/1/2；`dup`/`dup2`/`dup3`/`fcntl` 都会改变它 |
| 错误面 | 写普通文件 `EROFS`、打开目录写 `EISDIR`、`read` 目录 `EISDIR`、关闭的 fd `EBADF`、缺失路径 `ENOENT` |

两条 ABI 共用同一张表：glibc 程序的 `open("/etc/motd")` 与 shell 的
`cat /etc/motd` 都落到 `vfs::lookup` + 该进程的 fd 表。`struct stat` 与
`linux_dirent64` 由内核按 x86_64 布局填写，stdout 因 `fstat` 看到字符设备、
`ioctl(TCGETS)` 成功而自动切到**行缓冲**——`printf` 的输出因此逐行出现。

边界（写进代码而不是文档里糊过去）：

- 只读：`O_CREAT` 返回 `-EROFS`，没有块设备与写回路径；
- tty 是原始模式：`read` 逐字节返回、没有行规程与回显，`TCGETS` 如实报
  0 标志位，`TCSETS*` 接受但不改变行为；
- `S2b`（文件能力留在用户态服务里）需要先补**双向 IPC**：当前用户态只有
  `ipc_recv`/`wait`，没有发送方向的系统调用，所以这一版把 VFS 放在内核里，
  并在路线图里保留 S2b。

### glibc 阶段收尾（0.4.0）

GNU 兼容的阶段性目标到此完成：静态 glibc 程序能在 ring3 启动（0.3.0），
并能通过只读 VFS 与 fd 表打开、读取、`fstat`、`readdir` 文件（0.4.0）。
下面这些**明确留给后续阶段**，不在本阶段内继续扩展：

- 信号：`rt_sigaction`/`rt_sigprocmask`/`sigaltstack` 只记录、不投递；
- 进程：没有 `fork`/`vfork`/`clone`/`execve`/`wait4`，不能拉起子进程；
- 文件：只读（`EROFS`），没有块设备、管道、socket、`/proc`、`statx`；
- 调度：`futex` 在单线程下直接放行，没有真正的线程等待语义。

下一步不从 x86_64 继续加系统调用，而是开启硬件阶段：**AArch64 后端与
Redmi Note 5A（`ugglite` / MSM8937）真机启动**，使用 `fastboot boot` 临时启动
不改分区，首个里程碑是屏幕点亮。

## AArch64 真机 bring-up（进行中）

主线仍是 x86_64。`aarch64/` 是并行的引导包，目标是把同一套内核搬到小米
Redmi Note 5A（`ugglite` / MSM8937）上，第一个里程碑是**屏幕点亮**。它独立成
workspace：目标三元组、链接脚本、启动汇编与板级接线跟 x86 侧完全不同。

目前实现的引导所需能力：

- 64 字节 arm64 Image 头（QEMU `-kernel` 与 Android boot image 共用）、
  EL2→EL1 降级、16 入口异常向量表
- MMU：39 位 VA、4 KiB 粒度，低 1 GiB 按 Device 属性（外设寄存器不能走缓存），
  其余按普通内存
- 设备树解析：`/memory`、`/chosen`、`/reserved-memory`（含 LK 连续 splash 帧缓冲）、
  `/psci`
- **帧缓冲文本终端**：直接写 LK 留下的 splash 取存区，日志上屏；
  另有**黑匣子**把同一份日志写进保留区尾部，供复位后取证
- 串口双后端：QEMU 用 PL011，真机用 Qualcomm UART DM（`feature = "uart-dm"`，
  沿用 LK 已初始化的 115200 8N1，不碰寄存器配置）
- **自保复位**：失败路径 3 s、自检通过后 30 s 自动复位回 Android（PSCI，失败时
  APSS 看门狗兜底），避免内核挂在黑屏上

```bash
make aarch64            # 编译并转成 arm64 Linux Image
make aarch64-run        # QEMU virt（cortex-a53）启动
make aarch64-test       # 无头断言 9 项：EL1/MMU/DTB/timer/BRK/光栅化/自检
```

真机镜像用 `tools/mkbootimg`（Rust 实现，不依赖 python）以原厂 boot.img 为模板
打包，布局与原厂**逐字节同构**：v0 头、page 2048、内核段 = `gzip(Image)` + 裸 FDT
（即 `Image.gz-dtb`，LK 解压 gzip 流后紧接着找 FDT 魔数）。

```bash
make aarch64-bootimg BOOT_TEMPLATE=/path/to/stock-boot.img BOOT_DTB=/path/to/fdt.dtb
fastboot boot aarch64/target/mhk-boot.img
```

`fastboot boot` 只把镜像装进内存启动，不写任何分区，重启即回原厂系统。
当前进度：镜像已能通过 LK 的设备树检查并跳转，但屏幕仍黑、PSCI 与看门狗复位
尚未生效，因此下一步是接上 debug UART（驱动已就绪）取得第一条日志，再自行
初始化 MDSS/DSI 点亮面板。设备事实、踩坑与路线见
[HANDOFF-ugglite.md](HANDOFF-ugglite.md)。

## 快速开始

前置：`rustup`、`qemu-system-x86_64`、`git`。

```bash
rustup toolchain install                                   # 读取 rust-toolchain.toml
cargo install bootimage --version '^0.10'                  # 生成可启动镜像所需
make run                                                    # 构建并在 QEMU 中启动
```

> **构建顺序**：内核用 `include_bytes!` 把 `user/` 包的产物嵌进 ramdisk，
> 因此必须先构建用户程序（`make user`）。Makefile 的 `check`/`build`/`run`
> 等目标已自动带上该依赖；手工执行 `cargo check` / `cargo bootimage` 前
> 请先跑一次 `make user`，否则内核编译会报找不到文件。

常用命令（见 [Makefile](Makefile)）：

| 命令 | 作用 |
|---|---|
| `make user` | 构建用户态程序（`user/`，独立 workspace，产出 console/shell/hello） |
| `make check` | `make user` + `cargo check`，最快的类型检查 |
| `make build` / `make release` | 构建 debug / release 可启动镜像 |
| `make run` | QEMU 启动 |
| `make debug` | QEMU 以 GDB 服务端启动（`-s -S`） |
| `make selftest` | 启动两个忙循环线程，验证中断内抢占 |
| `make ipc-selftest` | 验证注册表/阻塞通道/超时/睡眠式 Mutex |
| `make test` | 无头 QEMU 集成测试（注入按键、断言串口标记） |
| `make glibc-hello` | 用主机 gcc 静态链接两个 glibc 验收程序（`target/linux/glibc-{hello,filetest}`） |
| `make linux-compat` | Linux ABI + VFS 验收：glibc 程序在 ring3 跑通、读写文件并正常退出 |
| `make bench` | 微基准（release 镜像）：syscall 往返、上下文切换、agent 指令吞吐 |
| `make version-check` | 校验 Cargo/README/CHANGELOG 的版本号一致 |
| `make fmt` / `make lint` | 格式检查 / Clippy（内核 + 用户程序） |
| `make aarch64` / `aarch64-run` / `aarch64-test` | AArch64：编译成 Linux Image / QEMU 启动 / 无头断言 |
| `make aarch64-bootimg` / `aarch64-probe-bootimg` | 打真机 boot image（`Image.gz-dtb` 布局）/ 最小探针镜像 |
| `make mkbootimg` / `mkbootimg-test` | 构建主机打包工具 / 它的单元测试 |

## 控制台与 shell

内核用 VBE(dispi) 把显示切到 1280x800x32 的**线性帧缓冲**，再用 8x8 点阵
字体渲染 80x50 字符网格终端（滚动、退格、清屏、按日志级别着色）。检测不到
VBE（例如真实硬件）时自动回退到 VGA 文本模式；**串口始终有一份完整输出**，
无头测试因此只看 COM1。

启动后 ramdisk 里的两个程序依次运行：

- `console`：IPC 消息循环示例，打印内核发来的消息（含 4 KiB 共享帧载荷）；
- `shell`（用户态 init）：交互式终端，`help` / `ps` / `agents` /
  `spawn <name>` / `ls [dir]` / `cat <file>` / `echo` / `clear` / `pid`。
  `spawn hello` 会启动 hello 示例；`ls`/`cat` 走 Linux ABI 与内核 fd 表。

```text
MHK> ps
pid name
1 console
2 shell
MHK> ls /etc
ls /etc:
  motd
MHK> cat /etc/motd
Welcome to MHK (MAHE Kernel).
...
MHK> agents
id name state pc insns mbox
5 pulse blocked pc=3 insns=8 mbox=0
MHK> spawn hello
spawned `hello` as pid 3
[hello] started in ring3, pid 3
```

按键路径：键盘中断把解码后的字符放进队列，并唤醒在 `SYS_WAIT_KEY` 上阻塞的
shell 线程（`pending_wakes` 保证「唤醒早于挂起」不丢事件）。

## 测试与基准

无头 QEMU 集成测试（`make test`）通过 monitor 注入按键驱动 shell，再断言串口
输出：帧缓冲就绪、`int 0x80` 来自 ring3、IPC 与零拷贝载荷、agent 自检 14/14、
agent 演示与定时唤醒、`ps`/`agents` 输出、`spawn hello` 的退出码，以及
`ls /etc`/`cat /etc/motd` 经内核 VFS 读出的目录项与文件内容；同时断言日志里
不出现 `FAILED` / `[agent] fault` / `PANIC`。

Linux 兼容性验收（`make linux-compat`）单独跑一份带 `linux-compat` 特性的镜像：
第一个程序验证启动面（`brk` 起点、printf、退出码），第二个 `filetest` 验证
VFS 与 fd 表（`fstat` 大小、`read` 内容、关闭后 `EBADF`、`isatty`、
`readdir`、缺失路径 `ENOENT`），并**拒绝**任何未知系统调用与 CPU 异常。

微基准（`make bench`，release 镜像，单位 TSC 周期，仅比较数量级；数值随机器浮动）：

```text
[bench] agent: 52 cycles per instruction (640000 instructions)
[bench] agent dispatch: 1675 cycles per 32-instruction quantum (VM only)
[bench] context switch: 2168 cycles per yield round trip (10000 round trips)
[bench] syscall: 881 cycles per int 0x80 round trip (10000 calls)
```

## 目录结构

```text
src/
  arch/x86_64/   gdt.rs idt.rs interrupts.rs context.rs usermode.rs
  memory/        frame_allocator.rs paging.rs heap.rs
  task/          thread.rs scheduler.rs selftest.rs bench.rs
  process/       mod.rs elf.rs ramdisk.rs
  vfs/           mod.rs（只读 ramfs 节点表、路径规范化、每进程 fd 表）
  ipc/           channel.rs registry.rs shared.rs selftest.rs
  agent/         agent.rs vm.rs sched.rs demo.rs bench.rs
  sync/          spinlock.rs waitqueue.rs mutex.rs
  syscall/       mod.rs（int 0x80 桩与分发）
  linux/         mod.rs entry.rs stack.rs（Linux ABI：syscall 入口/分发/初始栈）
  server/        console_server.rs
  utils/         console.rs framebuffer.rs logger.rs panic.rs
user/                        用户态程序包（no_std，自成 workspace）
  src/lib.rs                 公共库：系统调用封装与行缓冲
  src/main.rs                控制台服务（IPC 消息循环）
  src/bin/shell.rs           shell / 用户态 init
  src/bin/hello.rs           最小示例程序
  fs/                        ramfs 文本（motd.txt / readme.txt，构建期内嵌）
  user.ld                    链接脚本（基址 = USER_PROGRAM_BASE）
  x86_64-user.json           用户态目标规格
  glibc/hello.c              Linux ABI 验收程序（主机 gcc 静态链接 glibc）
  glibc/filetest.c           VFS + fd 表验收程序（open/read/fstat/readdir）
aarch64/                     AArch64 引导包（独立 workspace）
  src/boot.S                 Image 头、启动汇编、异常向量表
  src/arch/                  PL011 串口、MMU、异常分发、generic timer
  link.ld                    链接脚本（镜像基址可 --defsym 覆盖，真机 0x80008000）
tools/mkbootimg/             主机工具：Android boot image 打包/查看（Rust，无 python 依赖）
tests/               无头 QEMU 测试：integration.sh、linux-compat.sh、aarch64-boot.sh
.github/workflows/   CI（构建/格式/Clippy/集成测试/基准/版本校验/发布）
x86_64-blog_os.json  内核目标规格（no_std、软浮点、关闭 redzone）
.cargo/config.toml   build-std、json target、QEMU runner
```

## 发布流程

1. 同步版本号：内核与用户程序 `Cargo.toml`、三份 README 的「当前版本」、
   `CHANGELOG.md` 的新条目；`make version-check` 校验一致性。
2. 全量验证：`make user` → `make fmt` → `make lint` → `make test` →
   `make linux-compat` → `make bench`（可选 `make selftest` / `make ipc-selftest`）。
3. 打 tag：`v<主>.<次>.<修订>`（如 `v0.2.0`），CI 校验 tag 与 `Cargo.toml`
   版本一致，并构建 release 镜像归档为构建产物。

## 路线图

- [x] **P0 工程基线**：可复现构建、Makefile、CI、品牌统一为 MHK
- [x] **P1 抢占式调度**：中断内切换、`RFLAGS` 保存、退出线程回收、`TSS.RSP0`
- [x] **P2 IPC/同步**：等待队列、睡眠式 Mutex、命名注册表与权限位、共享帧零拷贝
- [x] **P3 用户态**：ring3 段与 `int 0x80`、进程与独立地址空间、ramdisk + ELF 加载
- [x] **P4 可观测/生态**：帧缓冲终端、用户态 shell/init、无头集成测试与微基准
- [x] **P5 能力下沉**：内核态 agent 运行时（调度/生命周期/字节码执行/状态维护）、
  三语文档、CI 发布门禁、0.2.0 发布
- [x] **P6 GNU 兼容**：Linux ABI 兼容层——`syscall` 入口、Linux 编号与 errno、
  `auxv`/TLS/`brk`/匿名 `mmap`、低地址用户映射写时克隆、SSE 使能；
  主机 gcc 静态链接的**真实 glibc 程序**在 ring3 跑通并正常退出（0.3.0）
- [x] **P7 VFS 与 fd 表**：只读 ramfs（编译期节点表、目录推导、路径规范化）、
  每进程 fd 表、Linux 文件系统调用面；glibc 的 `opendir/readdir` 与 shell 的
  `ls`/`cat` 走同一条路径（0.4.0）
- [ ] **P8 计划**：双向 IPC 与用户态文件服务（S2b）、可写文件系统、
  agent 能力位与配额、进程崩溃隔离与重启、SMP 支持

### 用户态 shell 与 POSIX 兼容路线

当前 shell 是 ring3 的单进程最小实现（内置命令 + 按键路径），没有文件、fd 与进程创建。
「跑真正的 bash」不是一步能到的目标：bash 同时依赖文件系统、fd 表、`fork`/`execve`/`wait4`、
信号投递与 tty/termios。按下面的顺序推进，每一步都能独立演示：

| 阶段 | 内容 | 依赖 |
|---|---|---|
| **S1 shell 2.0** | 管道、输入/输出重定向、`;`/`&&` 串联、环境变量、历史与行编辑、`cd`/`ls`；仍是 ring3 Rust，文件操作经 IPC 交给文件服务 | 现有 IPC + `spawn` |
| **S2 VFS 服务 + fd 表** | S2a（0.4.0 已完成）：内核只读 ramfs + 每进程 fd 表 + Linux 文件系统调用；S2b：把文件能力留在用户态服务，内核只保留 `fd → 端点` 转发 | S1；S2b 还需双向 IPC |
| **S3 POSIX 子集** | 在已跑通的 Linux ABI 之上补 `open`/`stat`/`ioctl`/`fork`/`execve`/`wait4`/`signal` 与 tty/termios、僵尸回收；先跑通 `ash`/`busybox` | S2 + 信号投递 |
| **S4 真正的 bash** | 在 S3 之上补齐 readline 细节与作业控制（进程组、`SIGTSTP`/`SIGCONT`、`tcsetpgrp`） | S3 |

取舍：S1/S2 把「服务化文件」和「shell 体验」做扎实，S3 先让静态 libc 程序在
现有 ABI 上跑起来（0.3.0 完成 `syscall`/`auxv`/TLS/`brk`/`mmap`，0.4.0 完成
只读 VFS 与 fd 表，即 S2a），再用 `ash` 验证 ABI 正确性并控制 libc 暴露面，
最后才引入 bash——否则会在同时调试文件系统、信号和 readline 三个未知量。
S2b 要求先把 IPC 补成双向（用户态目前只有 `ipc_recv`/`wait`），再谈「文件能力
留在用户态服务」。
S1–S4 只在用户态与 IPC 边界上扩展，不破坏微内核「内核只做地址空间/线程/IPC/agent」的边界。

## 许可证

本项目以 GNU General Public License v3.0（GPL-3.0-only）授权，详见 [LICENSE](LICENSE)。
