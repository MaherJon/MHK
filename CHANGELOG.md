# 更新日志

本项目的所有重要变更都记录在此文件中。

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

## [0.4.0] - 2026-12-26

**主题：VFS 与 fd 表——只读 ramfs 接入 Linux ABI，glibc 的 `open`/`read`/`fstat`/`readdir` 真跑通。**

### 新增

- **只读 ramfs（`src/vfs`）**：编译期节点表（`/etc/motd`、`/readme.txt`、
  `/bin/hello`、`/dev/{null,tty,console}`），目录项由路径推导（`/`、`/etc`、
  `/bin`、`/dev`），路径规范化支持 `.`/`..`/重复斜杠；写普通文件返回 `EROFS`。
  文本内容来自 `user/fs/`（`include_bytes!`），程序镜像复用 ramdisk 的同一份字节。
- **每进程 fd 表**：`Process` 持有 `SpinLock<FdTable>`（32 项），进程创建即安装
  0/1/2（0 只读 tty、1/2 只写 tty）；tty 读走键盘阻塞、写走控制台，
  `/dev/null` 读 EOF、写丢弃。`read`/`write` 改为 fd 表驱动，不再是「只认
  0/1/2」的硬编码。
- **Linux 文件系统调用面**：`openat`/`open`/`close`/`read`/`pread64`/`lseek`/
  `fstat`/`newfstatat`/`stat`/`getdents64`/`dup`/`dup2`/`dup3`/`fcntl`/
  `access`/`faccessat`/`ioctl`（`TCGETS`/`TIOCGWINSZ`）/`getcwd`；`struct stat`
  与 `linux_dirent64` 按 x86_64 布局填写，错误面覆盖 `ENOENT`/`EBADF`/`EISDIR`/
  `ENOTDIR`/`EMFILE`/`EROFS`/`ENAMETOOLONG`。`.bss` 里的 stdio 因此拿到
  字符设备 + `isatty` → stdout 自动**行缓冲**。
- **glibc 验收程序 2（`user/glibc/filetest.c`）**：`open`/`fstat`/`read`/`isatty`/
  `opendir`/`readdir`/`close`，外加「关闭后 `EBADF`」「缺失路径 `ENOENT`」；
  `tests/linux-compat.sh` 逐条断言（含 `fstat` 大小、文件首行、目录项数量）。
- **shell `ls` / `cat`**：用户态经 Linux ABI（`syscall` 指令 + 同一张 fd 表）访问
  内核 VFS；集成测试注入按键断言目录项与文件内容。

### 变更

- `git`/构建：`make glibc-hello` 一次产出 `glibc-hello` 与 `glibc-filetest`；
  `make linux-compat` 同时验收启动面与 VFS/fd 表。
- 文档：三份 README 新增「文件系统与 fd 表（VFS）」章节、启动顺序与路线图
  （S2a 完成、S2b 需先补双向 IPC）。

### 已知边界

- 文件系统只读：`O_CREAT` 返回 `EROFS`，没有块设备与写回路径。
- 没有 cwd（相对路径按根解释）、没有 `fork`/`execve`、没有信号投递。
- tty 是原始模式：`read` 逐字节返回、无行规程与回显，`TCGETS` 如实报 0 标志位。
- `S2b`（用户态文件服务）仍需要先补双向 IPC：用户态目前只有 `ipc_recv`/`wait`。

## [0.3.0] - 2026-12-26

**主题：GNU 兼容——主机 gcc 静态链接的真实 glibc 程序在本内核跑通。**

### 新增

- **Linux ABI 兼容层（`src/linux`）**，与既有 `int 0x80`（MHK 自有 ABI）并存：
  - `syscall` 指令入口：`EFER.SCE` + `LSTAR` + `SFMASK`（清 `IF/TF/DF/AC/NT`），
    入口保存用户 `rsp` 并切到本线程内核栈；返回用 `iretq` 构造 5 元组帧，
    不依赖 `sysretq` 的 GDT 段序约束。
  - Linux 系统调用编号与负 errno：`read`/`write`/`writev`、`mmap`/`munmap`/
    `mprotect`、`brk`、`arch_prctl`（`ARCH_SET_FS`/`GET_FS`）、
    `clock_gettime`/`gettimeofday`/`nanosleep`、`uname`、`getpid`/`gettid`/
    `getppid`、`rt_sigaction`/`rt_sigprocmask`/`sigaltstack`（记录不投递）、
    `futex`（单线程直接放行）、`getrandom`、`sched_getaffinity`、
    `getrlimit`/`prlimit64`、`exit`/`exit_group`。
  - 线程新增 `fs_base`：`arch_prctl` 写入并记账到线程对象，调度器切换线程时
    恢复 `IA32_FS_BASE`，被抢占的 TLS 指针不会串到别的进程。
  - 进程初始栈按 Linux 约定构造：`argc`/`argv`/`envp`/`auxv`
    （`AT_PAGESZ`/`AT_PHDR`/`AT_PHENT`/`AT_PHNUM`/`AT_ENTRY`/`AT_RANDOM`/
    `AT_EXECFN`/`AT_PLATFORM`/`AT_CLKTCK` 等），入 ring3 前清零通用寄存器。
- **低地址用户映射**：用户区间扩展到 `0x1000_0000`（256 MiB）起。低半区的
  L3/L2/L1 与内核启动地址空间共享，`AddressSpace::map_user_page` 在触达共享
  表时先**克隆**成私有，内核页表不会被用户页污染；新增
  `unmap_user_page`/`protect_user_page`。
- **ELF 加载器**：`Image` 暴露 `AT_PHDR`/`phentsize`/`phnum`/装载末尾，
  段范围校验改为「用户区 + 不与内核头部重叠」。
- **SSE 使能**：启动时置 `CR4.OSFXSR|OSXMMEXCPT`、清 `CR0.EM/TS`，
  否则宿主 glibc 的 `movd`/`movaps` 在 ring3 触发 #UD。
- 构建与验收：`make glibc-hello`（主机 gcc `-static -no-pie` 链接 512 MiB 基址）、
  `make linux-compat`（`linux-compat` 特性 + 无头 QEMU 断言：glibc 输出、
  `brk` 登记、退出码 0，并拒绝未知系统调用/CPU 异常/panic）。

### 已知边界

- 没有文件系统：`open`/`openat`/`stat`/`readlinkat` 返回 `-ENOENT`，
  `ioctl(TCGETS)` 返回 `-ENOTTY`（stdio 因此全缓冲，退出时刷新）。
- 没有信号投递与 `fork`/`execve`/`wait4`：相关调用记录后返回成功或 `-ENOSYS`。

## [0.2.1] - 2026-12-19

**主题：打磨演示噪声，补齐 shell/POSIX 路线图。**

### 变更

- 演示 agent `pulse` 只在前 3 轮输出，之后转为静默的定时循环：仍每 ~3 秒被时钟
  唤醒（定时睡眠、阻塞态、状态快照继续演示），但不再刷屏；`agents` 里仍能看到它。
- README（中/英/俄）路线图新增「用户态 shell 与 POSIX 兼容路线」：S1 shell 2.0 →
  S2 VFS 服务 + fd 表 → S3 POSIX 子集（musl + `ash`/`busybox`）→ S4 真正的 bash，
  并说明每阶段依赖与「为什么 bash 放最后」的取舍。

## [0.2.0] - 2026-12-12

**主题：能力下沉——agent 运行时进入内核态，文档与发布流程补齐三语与门禁。**

### 新增

- **内核态 agent 运行时（`src/agent`）**：agent 的调度、生命周期、指令执行与
  状态维护全部由内核独立完成，不依赖任何用户态组件。
  - agent 对象：状态机（`created`/`ready`/`running`/`blocked`/`suspended`/
    `terminated`）、8 个通用寄存器、有界邮箱（32 条）、执行统计。
  - 定长字节码 VM：每条指令 8 字节，20 条指令（数据运算、跳转、`emit`、
    `send`/`recv`、`yield`、`sleep`、`halt`），单程序上限 256 条指令。
  - agent 调度器：就绪队列 + 时间片（32 条指令）、运行器线程驱动、
    阻塞/唤醒、定时睡眠（时钟节拍）、挂起/恢复/终止/回收、累计统计。
  - 纯内核演示：`worker`（收消息翻倍转发）、`collector`（求和输出后结束）、
    `pulse`（定时唤醒）三段字节码在内核里完成全链路，启动自检 14/14 项。
- **`agents` 系统调用（号 11）**：只读控制面，用户态可观察内核 agent 列表；
  shell 新增 `agents` 命令。
- **三语文档**：[README.md](README.md)（中文）、[README.en.md](README.en.md)
  （English）、[README.ru.md](README.ru.md)（Русский），结构与内容一一对应。
- **发布门禁**：CI 增加版本一致性校验（`Cargo.toml` / `Cargo.lock` /
  `README*.md` / `CHANGELOG.md`）、tag 格式校验与 release 镜像构建归档。
- **agent 微基准**：字节码指令吞吐与量子调度开销（`make bench`）。

### 修复

- **调度器抢占窗口**：`schedule()` / `block_current()` 在「释放调度器锁」到
  「完成上下文切换」之间曾短暂开中断，此时 `running` 已指向下一个线程，
  被时钟中断抢占会让两个线程共用一套栈（现象为 `rip`/`rsp` 落在堆区间）。
  现在这两个函数在整段关键路径上保持关中断，切换返回后再恢复进入时的状态。
- **`SLEEP` 指令重放**：睡眠在登记截止节拍时即消费该指令并推进 `pc`，
  修复「睡眠中的 agent 被唤醒后再次进入睡眠」的挂死。
- **邮箱唤醒语义**：只有等待邮箱的 agent 会被消息提前唤醒，睡眠中的 agent
  不再被消息打断。
- **`make bench` 构建缓存**：切换 feature 后 cargo 可能复用上一次的内核产物，
  导致基准镜像里没有基准代码；构建前强制重编内核，基准改用 release 镜像。

### 变更

- 内核与用户程序版本号统一到 `0.2.0`。
- `make bench` 现在用 release 镜像测（debug 的量级失真一个数量级），
  并同时输出 syscall 往返、上下文切换、agent 指令吞吐与量子调度开销。

## [0.1.0] - 2026-12-11

**首个可发布版本：微内核骨架 + 用户态服务。**

### 新增

- 工程基线：可复现构建（固定 nightly）、`Makefile`、CI、GPL-3.0 许可。
- 中断与抢占：GDT/TSS、IDT、8259 PIC、时钟/键盘中断收尾处的上下文切换，
  `Context` 保存 RFLAGS 保证中断开关状态正确。
- 任务子系统：内核线程对象、轮转调度器、阻塞/唤醒（`pending_wakes` 防丢
  唤醒）、定时等待、退出线程回收队列。
- 内存：位图物理帧分配、页表（`OffsetPageTable`）、可增长内核堆、
  按指定 L4 映射的独立地址空间。
- IPC 与同步：ticket 自旋锁（含 `lock_irqsave`）、通用等待队列、睡眠式
  Mutex、有界消息通道（阻塞/定时收发）、命名注册表与权限位、共享帧零拷贝。
- 用户态：ring3 段与 `int 0x80` 系统调用、进程对象与独立地址空间、
  ramdisk + ELF64 加载器、用户态控制台服务。
- 可观测性：线性帧缓冲终端（VBE + 8x8 字体，VGA 文本回退）、
  用户态 shell/init（`ps` / `spawn` / `echo` / `clear` / `pid`）、
  无头 QEMU 集成测试。

[0.3.0]: https://github.com/MaherJon/MHK/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/MaherJon/MHK/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/MaherJon/MHK/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/MaherJon/MHK/releases/tag/v0.1.0
