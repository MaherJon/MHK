# 交接文档：Redmi Note 5A（ugglite）AArch64 真机 bring-up

> 面向接手的 agent（Codex）。读者默认没有任何本次会话的上下文。
> 最后更新：2026-12-29，作者为 TraeCode 会话。

---

## 阶段切换（2026-12-29）：全内核改用 C 重写

用户决定放弃 Rust，**用 C 重写整个内核**。已确认的三条边界：

1. **范围**：全内核（x86_64 的 GDT/IDT、帧分配、页表、调度、进程、IPC、VFS、
   Linux ABI、agent 运行时要逐个迁到 C），不只是真机 bring-up
2. **位置**：同仓库新建 `kernel-c/` 目录，与 Rust 树并存，各自独立构建
3. **Rust 树**：保留到 C 版功能对齐之后再删（`make test` / `make linux-compat`
   仍应保持可跑，作为行为对照）

### 已完成（可运行，`make c-test` 全绿）

`kernel-c/` 目前是一个能真正启动、并且带内存管理与异常处理框架的 C 内核：

- **引导**：Multiboot1 + 两层结构。QEMU 的 `-kernel` 只接受 32 位 ELF
  （`Cannot load x86-64 image, give a 32bit one`），所以
  `boot/boot32.S` 是 ELF32 加载器（建恒等映射页表、开 PAE/LME、载入自己的
  GDT、`ljmp` 进长模式），64 位内核经 `objcopy -O binary` 变成 blob，
  作为 `.kernel64` 段链到 **0x200000**，加载器直接跳过去
- **64 位侧**：`boot/start64.S` 按 `__bss_start..__bss_end` 清零 bss、建栈，
  然后调 `kmain()`；`kernel/kmain.c` 串口初始化后按顺序接上各模块并跑自检
- **目录结构**（按子系统划分，2026-12-30 整理）：
  ```
  kernel-c/
  ├── Makefile
  ├── boot/            引导与中断入口：boot32.S start64.S isr.S linker32/64.ld
  ├── include/         公共头文件（types/io/kprintf/pmm/paging/…）
  ├── arch/x86_64/     架构相关：gdt idt trap pic irq timer + switch.S usermode.S user_prog.S
  ├── drivers/         设备驱动：serial.c（COM1）
  ├── kernel/          内核核心：kmain kprintf panic sched syscall userland
  ├── lib/             通用库：kstring.c
  └── mm/              内存管理：pmm paging heap space
  ```
  构建产物按同一结构落在 `build/`（`build/mm/pmm.o` 等），并启用 `-MMD -MP`
  跟踪头文件依赖——改一个 `.h` 会自动重编所有引用它的模块。
- **模块**（逐个有实跑断言）：
  | 文件 | 作用 |
  |---|---|
  | `drivers/serial.c` / `include/io.h` | COM1 115200 8N1 输出；端口/CR/MSR 内联封装 |
  | `kernel/kprintf.c` | `%s %c %d %u %x %X %p`、`0` 填充与宽度；64 位除 10 用乘魔数实现，**不依赖 libgcc** |
  | `arch/x86_64/gdt.c` | 自有 GDT：内核代码/数据、DPL=3 用户段、64 位 TSS（`rsp0` + IST1 双故障栈），`ltr` 装载 |
  | `arch/x86_64/idt.c` / `boot/isr.S` / `arch/x86_64/trap.c` | 256 门 IDT；32 个异常桩 + 16 个 IRQ 桩（向量 32..47）统一栈帧；`int3`/`int 0x80` 只计数返回，#PF 可现场修复后 iret 重试，其余异常打印现场并 panic |
  | `arch/x86_64/pic.c` / `irq.c` | 8259 重映射到 0x20/0x28；`irq_dispatch` 先 EOI 再处理（IRQ0 接定时器） |
  | `arch/x86_64/timer.c` | 8254 PIT 通道 0，100 Hz（除数 11932），只做心跳计数 |
  | `kernel/sched.c` / `arch/x86_64/switch.S` | 抢断式内核线程：每任务 16 KiB 独立栈，`switch_context` 换栈切换；5 tick 时间片轮转 |
  | `mm/space.c` | 进程地址空间：独立 PML4 + 1 GiB 恒等大页（无 USER 位，ring3 访问被拒）+ 用户 4 KiB 页 |
  | `kernel/syscall.c` / `arch/x86_64/usermode.S` | `int 0x80` 分发（write/exit）；`user_enter` 搭 iret 帧、切 CR3 进 CPL=3，`user_exit_to_kernel` 切回内核 CR3 与内核栈 |
  | `kernel/userland.c` / `arch/x86_64/user_prog.S` | 把内嵌的用户程序（位置无关）拷到 0x400000 执行，返回 exit 码 |
  | `mm/pmm.c` | Multiboot mmap → 4 KiB 帧位图分配器（可用位图 + 占用位图双图），管理范围限定在恒等映射的 1 GiB 以内 |
  | `mm/paging.c` | 4 KiB 页映射/解映射、`translate`、**2 MiB 大页按需拆分** |
  | `mm/heap.c` | bump 分配器，从 0x40000000 起按需取帧映射，`kmalloc/kcalloc` |
  | `kernel/panic.c` | `kpanic`（打印后 `cli; hlt`）与 `KASSERT` |
- **构建**：`make -C kernel-c` / `c-run` / `c-test`（根 Makefile 已加三个入口）
- 实测串口（-m 128M）：
  ```
  gdt: loaded at 0x21a400, 7 slots, tss=0x28, ist1 top 0x21a360
  idt: 256 gates loaded, #DF on IST1, syscall int 0x80
  pic: remapped to 0x20/0x28, all 16 lines masked
  pmm: 127 MiB usable, 125 MiB free, 32736 frames managed
  gdt: reload ok (cs 0x8, ss 0x10, tr 0x28)
  trap: #PF at 0x50000000 (read) repaired, retrying
  idt: int3 / int 0x80 / #PF recovery ok
  pic: mask/unmask readback ok
  pmm: alloc/free ok
  paging: 2 MiB -> 4 KiB split ok
  paging: 4 KiB map/unmap ok
  heap: allocation ok (8 KiB used, 12 KiB mapped)
  timer: PIT 100 Hz (divisor 11932)
  timer: 31 ticks observed, 6 context switches
  sched: worker-a/b both ran (a=5.2e7, b=5.1e7 loops)
  space: pml4 0x22c000 (kernel 0x102000), user code 0x400000 -> frame 0x22f000
  hello from ring3
  ring3: 2 syscalls from cpl=3, exit code 42
  all self-tests passed
  ```
  `-m 1G` 下同样全绿（`262112 frames managed`），说明管理范围随内存图正确伸缩。
  定时器断言的含义：0.3 s 内观察到 ≥30 个 tick、≥4 次上下文切换，且两个 worker
  的循环计数同量级（a≈b），证明抢占是**公平轮转**而不是某个任务饿死。
  ring3 断言的硬证据：用户 PML4 与内核 PML4 不同、用户 VA 0x400000 在用户空间
  指向新帧而在内核空间是恒等映射，且两次系统调用帧里的 CS 都带 CPL=3
  （若代码实际以 ring0 运行，`syscall_user_calls()` 会是 0 而直接 panic）。

### 踩坑记录（C 侧）

- Multiboot1 的 `flags/mem_lower/mem_upper` 是 **32 位**字段，用 `unsigned long`
  读会把偏移读错（第一版就打出了 `0x8000ffff0001fb80` 这种垃圾数字）
- 64 位内核走 `objcopy -O binary`，**`.bss` 不在文件里**：现在由 `boot/start64.S`
  用 `__bss_start/__bss_end` 手工清零，栈和位图都放 `.bss`，镜像里不再有空洞
- **`boot/start64.S` 里清零 `.bss` 会踩掉 `%rdi/%rsi`**：它们正是加载器传进来的
  Multiboot 指针和页表基址。第一版没保存，结果 `pmm` 读到全 0 的标志位、
  `paging_root` 拿到的是 `__bss_end`（串口里 `page tables: 0x2161a0` 就是线索），
  必须先 `movq %rdi,%rbx / %rsi,%r12` 存起来再清零
- 长模式下改 CS 只能靠 far return：`pushq $0x08; leaq 1f(%rip),%rax;
  pushq %rax; lretq`，`lgdt` 之后必须立刻做一次，否则还在用加载器的代码段
- 不压错误码的异常要让桩自己 `pushq $0` 补齐，否则 C 侧 `trap_frame` 里
  vector/error/rip 全部错位（有错误码的是 8/10/11/12/13/14/17/21/29/30）
- 异常入口**不能假设栈是 16 字节对齐**：桩里先用 `andq $-16, %rsp` 再
  `call trap_dispatch`，调用完用备份的 rsp 恢复
- 内核不链接 libgcc：任何 64 位除法（`/`、`%`、`printf` 里的十进制）都会拉进
  `__udivdi3` 导致链接失败。十进制用「乘 0xCCCCCCCCCCCCCCCD 取高半再右移 3」，
  溢出的乘法判断用 `unsigned __int128`
- `halt_forever` 必须标 `__attribute__((noreturn))`，否则 `kpanic` 报
  `'noreturn' function does return`
- 自检里写虚拟地址再读物理地址要落在**同一页内偏移**（第一版写了 +0 读了 +0x99，
  断言直接抓到）；解除映射后如果该物理页将来仍是 RAM，记得把恒等映射恢复
- TSS 的 `iomap_base` 设成 `sizeof(tss)`（越界）等于声明"没有 I/O 位图"，
  否则 CPU 会去读一块并不存在的位图
- **`switch_context` 的保存/恢复必须严格对称**：第一版只 `pushfq` 就换栈，
  切回老任务时从栈上 pop 出 6 个垃圾值再 `ret`，直接 `#GP error=0`
  （串口里 `ip=0x203723` 就是线索）。正确顺序是
  `push rbx/rbp/r12/r13/r14/r15/rflags`，恢复按逆序
- 新任务第一次从 `switch_context` 进入时是**普通 ret**，不是 `iret`，
  所以它的 rflags 必须由 `task_create` 预置成 `0x202`（IF=1）；
  否则任务一上手就关着中断，永远不会被 tick 抢占，整个系统卡死在第一个任务里
- 任务栈布局要对齐：入口 `rsp % 16 == 8`（SysV），因此预置栈用 9 个 8 字节槽
  （rflags + 6 寄存器 + rip + padding），少一个槽就会在 SSE/对齐指令上炸
- IRQ 处理器里先 `pic_eoi` 再调度：调度会切走当前任务，
  放后面会让 PIC 停在 in-service 状态挡住下一个 tick
- 运行期不要用 64 位 `%`/`/`：调度的环形下标第一版写了 `(running + i) % count`，
  会拉进 `__umoddi3`；改成 `index++ / if (index == count) index = 0`
- **切 CR3 之后不能再碰内核堆栈**：内核任务栈在 0x40000000（只有内核页表映射），
  所以 `user_enter` 必须先把 iret 帧搭在恒等映射区的 rsp0 栈上，再 `mov cr3` + `iretq`
- 用户映射要求**整条页表路径都带 USER 位**：`paging_map` 第一版只给新建的中间表
  设 U，遇到已存在的 PDPT/PD 项（从恒等大页拆出来的）就不补，结果 ring3 一取指
  就 #PF。修法是在 `next_table` 里对已有条目补 `PTE_USER`
- `int 0x80` 接上系统调用后，原来的自检桩会带着未定义的 rax 触发，
  可能误进 `sys_exit`。自检里必须显式把 rax 设成非法调用号
- ring3 演示期间要 `scheduler_pause()`：任务调度还没保存每个任务的 CR3/rsp0，
  切到内核线程会用到用户空间没映射的内核栈。进程级切换留到下一步
- `ld` 的 `$^` 会把链接脚本也算进输入，必须显式列目标文件
- 本机**没有 AArch64 交叉编译器**（无 clang、无 aarch64-*-gcc、无 ld.lld）：
  AArch64 侧要跑 C 必须先补工具链（可从 Debian 镜像取 `gcc-14-aarch64-linux-gnu`
  等 deb 解包到本地，参考此前 qemu/fastboot 的做法），x86_64 侧用主机 gcc 即可

### 建议的迁移顺序

1. ✅ x86_64 内存地基：Multiboot 内存图 → 帧分配器 → 页表 → 内核堆 → `kprintf`
2. ✅ GDT/IDT/PIC：异常与中断向量就位，`kpanic` 接管 #PF/#GP/#DF，#DF 在 IST 栈上
3. ✅ 定时器 + 调度：PIT 100 Hz 驱动 IRQ0，抢占式轮转 3 个内核线程（main + 2 worker）
4. ✅ 进程地址空间 + ring3：独立 PML4、用户页 4 KiB、`iretq` 进 CPL=3，
   `int 0x80` 完成 write/exit 并切回内核
5. ⏭ **下一步：进程级调度**（每任务保存 CR3 + 独立 rsp0 栈 → 用户进程可被抢占），
   然后是 fork/exec 语义、IPC
6. x86_64：VFS + fd 表、Linux ABI（glibc 验收）
7. AArch64：补交叉工具链后，把现有 `aarch64/` 的引导/MMU/DTB/帧缓冲/串口/PSCI
   逻辑用 C 重写，再继续真机 bring-up
8. 两边功能对齐后再删除 Rust 树

---

## 0. 当下最急：设备黑屏无响应

我们只用了 `fastboot boot`（把镜像装进 DRAM 临时启动），**没有写任何分区**，存储与系统未受影响。

已让用户尝试的恢复顺序（若用户尚未反馈成功，继续按此推进）：

1. 长按电源键 **20 秒**强制断电，松开等 3 秒，再按电源开机
2. 无反应则插充电器等 **5~10 分钟**（启动过程可能耗尽电量，低电量按电源无反应）
3. 仍无反应：USB 连电脑 → `fastboot devices`
   - 有设备：`fastboot reboot`
   - 无设备：试 **电源 + 音量下 15 秒** 进 fastboot，再 `fastboot reboot`
4. 设备管理器出现 `Qualcomm HS-USB QDLoader 9008` 说明进了 EDL，这种情况才需要 MiFlash + ugglite 官方线刷包（理论上用不到）
5. 顺带确认 `adb devices`：能连上说明已回 Android，只是屏幕没亮

设备上的 adb 与 fastboot 都接在**用户自己的 Windows 机器**上（`PS C:\Users\mh130>`），Linux 开发机上没有设备连接。所有真机操作都要以 PowerShell 命令的形式交给用户执行。

---

## 1. 设备信息（实测，非推测）

| 项 | 值 | 来源 |
|---|---|---|
| 机型 | 小米 Redmi Note 5A | `adb shell getprop` |
| codename | `ugglite` | `ro.product.device` |
| 平台 | `msm8937`（注意：不是最初假设的 msm8917） | `ro.board.platform` |
| hardware | `qcom` | `ro.boot.hardware` |
| ROM | `aosp_ugglite`（第三方 AOSP ROM），`buildvariant=userdebug`、`androidboot.selinux=permissive` | `ro.product.name` / 原厂 cmdline |
| root | adb shell **没有** `su`；`adb root` 未测试（userdebug 大概率可用） | 用户实测 |
| 屏幕 | 720×1280@60，video mode，面板节点 `qcom,mdss_dsi_sc_ili9881c_720p_video` | DTB |
| 内存 | 两段：`0x80000000 + 1 GiB`、`0xC0000000 + 1 GiB`（共 2 GiB） | DTB `/memory` |
| splash 取存区 | `reserved-memory/splash_region@83000000` 的 `reg = <0 0x90000000 0 0x1400000>` → **基址 0x90000000，20 MiB**（节点名里的 @83000000 是旧地址，LK 只改了 reg） | DTB |
| debug 串口 | `earlycon=msm_hsl_uart,0x78af000` → UART DM 基址 **0x078af000**（需焊线才能读） | 原厂 cmdline |
| PSCI | 有：CPU `enable-method = "psci"`、`qcom,use-psci` → 可用 `smc #0` 调 `SYSTEM_RESET` | DTB |
| DTB 根属性 | `qcom,msm-id = <0x12f 0 0x134 0 0x135 0>`、`qcom,board-id = <8 0>`、`qcom,pmic-id = <0x10019 0 0 0>`；**没有 `/chosen` 节点** | DTB |

### 原厂 boot image（`stock-boot.img`，取自用户机器）
- page_size **2048**，header v0，`kernel_size=11307817`（gzip 的 Image.gz）@ `kernel_addr=0x80008000`
- `ramdisk_size=801008` @ `0x81000000`，`tags_addr=0x80000100`
- **不带 DTB**（用户是用 `dd` 从 `boot` 分区整段 dump 的 64 MB，尾部是垃圾；本设备 DTB 不在 boot 分区里，LK 自己找）
- cmdline 含：`earlycon=msm_hsl_uart,0x78af000 ... buildvariant=userdebug androidboot.selinux=permissive`

### 相关文件在开发机上的位置（只读，来自用户上传）
- `/mnt/c/Users/mh130/fdt.dtb` —— 从手机 `/sys/firmware/fdt` 取的 **live FDT，300615 字节**（唯一可靠的设备树来源）
- `/mnt/c/Users/mh130/stock-boot.img` —— 原厂 boot.img（64 MB 分区 dump）

反编译命令（开发机没装 dtc，已解包到 /tmp，重启后需重做）：
```bash
cd /tmp/dtc && LD_LIBRARY_PATH=root/usr/lib/x86_64-linux-gnu \
  ./root/usr/bin/dtc -I dtb -O dts -f -o /tmp/ugglite.dts /mnt/c/Users/mh130/fdt.dtb
```
（dpkg-deb 解包 `device-tree-compiler`、`libfdt1`、`libyaml-0-2`；开发机无 sudo）

---

## 2. 项目进度

### 已完成并推送的里程碑
- `0.4.0`（commit `80742b0` + tag `v0.4.0`，已推送）：x86_64 主线完成只读 VFS + 每进程 fd 表，主机 gcc 静态 glibc 程序跑通
- `59d518a`（HEAD，**本地领先 origin/master 1 个提交**）：三语 README 收尾 glibc 阶段

### 未提交的新阶段内容（全部在工作树里，`git status` 可见）
- `aarch64/`（新）：独立 workspace 的 AArch64 引导内核
- `tools/mkbootimg/src/main.rs`（新）：Rust 写的 Android boot image 打包器
- `tests/aarch64-boot.sh`（新）：QEMU 串口断言脚本
- `Makefile`、`README.md`/`.en`/`.ru`、`CHANGELOG.md`、`.gitignore`（改）

### AArch64 引导内核现状（`aarch64/`）
| 文件 | 作用 |
|---|---|
| `src/boot.S` | 64 字节 arm64 Image 头、EL2→EL1、BSS 清零、异常向量表、保存 DTB 指针与 boot SCTLR |
| `src/arch/mmu.rs` | 39 位 VA / 4 KiB 粒度 / 4 个 1 GiB 块恒等映射（0–4 GiB） |
| `src/arch/exceptions.rs` | 统一栈帧 + BRK 自检 |
| `src/arch/serial.rs` | PL011（仅 QEMU），**手机上绝不能碰** |
| `src/arch/timer.rs` | generic timer：频率、计数、`busy_wait_ms` |
| `src/arch/fb.rs` | 线性帧缓冲 + 8×8 点阵文本终端，写 splash 区并做 `DC CVAC` cache clean |
| `src/fdt.rs` | FDT 解析：`/memory`、`/chosen`、`/reserved-memory`（含 splash 识别） |
| `src/console.rs` | 日志门面：屏幕终端 + 可选串口 |
| `src/main.rs` | 启动顺序：MMU → DTB → 串口(按平台) → 屏幕终端 → 各子自检 |
| `link.ld` / `link-phone.ld` | 公共布局（基址 0x40080000）/ 真机（基址 0x80008000 + text_offset 0x8000） |

### 已验证（QEMU `-M virt -cpu cortex-a53`，全绿）
`tests/aarch64-boot.sh` 断言 9 项：内核入口、EL1、MMU on、`fdt: memory 0x40000000 + 1024 MiB`、`fdt: stdout-path`、timer 频率与计数、BRK 闭环、帧缓冲光栅化自检、进入 idle。
`make fmt` / 两套 clippy / `make version-check` / x86 主线 `make test` 均通过。

### 常用命令
```bash
make user                  # x86 主线任何 cargo 操作前必须先跑
make test                  # x86 集成测试
make aarch64               # QEMU 版镜像（基址 0x40080000）
make aarch64-run           # QEMU 启动
make aarch64-test          # QEMU 串口断言（需要 qemu-system-aarch64）
make mkbootimg             # 主机工具（直接 rustc 编译）
make mkbootimg-test        # 工具自检
make aarch64-bootimg BOOT_TEMPLATE=/mnt/c/Users/mh130/stock-boot.img \
                     BOOT_DTB=/mnt/c/Users/mh130/fdt.dtb
```
产物：`aarch64/target/mhk-boot.img`（ARGB8888）、`aarch64/target/mhk-boot-rgb888.img`（RGB888），各 569344 字节。

---

## 3. 真机进度：卡在哪

### 已跨越的关卡
1. `fastboot boot` 命令本身可用（这台 2017 年 LK 支持临时启动）
2. **这台机器没有 `dtb` 分区**（`/dev/block/bootdevice/by-name/dtb` 不存在，
   用 dd 取回来的只是一行报错）→ DTB 必须由 boot image 携带
3. 从 `aboot`（ELF32/ARM，`0x8f606000`，已抠出字符串）确认它的 dev_tree 报错集合是
   `Bad magic in device tree table` / `Appended Device Tree Blob not found` /
   `Unable to find suitable device tree` 等，而 **`dtb not found` 属于另一条检查**——
   `fastboot boot` 按 **header v2 的 `dtb_size`/`dtb_addr`** 判断有没有 DTB。
   v0 头这两个字段是空的 → 一直报 `dtb not found`，QCDT 根本没被解析
4. `mkbootimg` 已修好 v1/v2 字段布局（AOSP 的 packed `u32 + u64 + u32`，
   `header_size=1648/1660`，`dtb_size@1648`、`dtb_addr@1652`），
   并支持 `--no-ramdisk` / `--no-qcdt`
5. 用 v2 头 + 裸 FDT / v2 头 + QCDT 两个变体再试：**不再报 dtb 错误，但设备黑屏且不复位**

### 真正的根因（2026-12-29 用社区资料定位）
社区 device tree（LineageOS `criticalerror99/android_device_xiaomi_ugglite`）的
`BoardConfig.mk` 写着 `BOARD_KERNEL_IMAGE_NAME := Image.gz-dtb` —— 这台机器的
boot image 是 **gzip 压缩内核 + 紧随其后的裸 FDT**，不是一个独立的 dtb 段。

实测原厂 boot.img 完全吻合：
- 头：v0、page 2048、`kernel_size=0xac8b29`(11.3 MB)、kernel@0x80008000、
  ramdisk 801 KB @0x81000000、tags@0x80000100
- 内核段前 4 字节 `1f 8b 08 00`（gzip），解压出 27 MB；
- FDT 魔数 `d00dfeed` 紧贴 gzip 流末尾，`total_size=0x4938e`(300558)；
  LK 还会在此之上追加 bootargs 等，所以手机里 `/sys/firmware/fdt` 是 300615 字节

因此之前的所有尝试（QCDT 表放各种偏移、v2 头的独立 dtb 段）都不对路：内核段不是
gzip，LK 解压这一步就失败/找不到 FDT，于是报 `dtb not found`。

`mkbootimg` 已加 `--append-dtb`：内核段 = `gzip(Image)` + 裸 FDT，`kernel_size`
覆盖两者（实测 `gzip(262187) + FDT(300615) = 562802`，FDT 魔数正好落在 gzip 流末尾）。
Makefile 默认 `BOOT_HEADER_VERSION=0`、`BOOT_APPEND_DTB=1`，与原厂一致。

### 可用的社区资料（都已核对过内容）
- `criticalerror99/android_device_xiaomi_ugglite`：BoardConfig（基址/页大小/偏移/
  cmdline/`Image.gz-dtb`）、fstab、init 脚本
- `zainarbani/android_kernel_xiaomi_msm8937`：内核源码（`ugglite_defconfig`、
  ILI9881C 面板驱动、MDSS/DSI 时序）——后续点亮屏幕的正确参数来源
- postmarketOS 的 santoni（同平台）页面：UART 走 **GPIO 4(TX)/5(RX)**，测试点 TP29/TP30
- Redmi 3s/5A 原理图 PDF：PM8937 GPIO 表明确 `GPIO_4 = UART_MSM_TX`，
  即 debug 串口的 SoC 引脚是 GPIO4，ugglite 的测试点就接在它上面

### 当前状态（真机接口已暂停）
- 现象：`fastboot boot` 之后屏幕全黑、设备不重启，只能长按电源恢复
- **两条复位手段都没生效**：PSCI `SYSTEM_RESET`（smc）与 APSS 看门狗（`0x0B017000`，
  可能时钟被 LK 门控）
- **所有软件取证通道都不存在**：无 `/dev/mem`（没开 CONFIG_DEVMEM）、无 `/proc/kcore`、
  无 ramoops/pstore（设备树 reserved-memory 里没有相关节点）
- 因此：设备是否真的执行到 `kmain` 仍未证实；每次实验的代价是"黑屏 + 手动长按 + 零信息"


### 当前症状
用户反馈：**设备黑屏、无任何反应**（在我们跳转之后）。尚无证据表明内核是否真的执行了。

### 假设（按可能性排序）
1. **内核跑了但屏幕没点亮**：fb 基址/格式不对，或 LK 在跳转前停掉了 MDSS 连续输出。内核停在 `wfe` 死等，SoC 不复位 → 看起来像关机
2. **内核极早期崩溃**（MMU/SCTLR 状态不对、入口地址错、某条指令异常）→ 挂死，PON watchdog 未复位
3. LK 接受镜像后自己挂死
4. 电池耗尽 / 已进 EDL

---

## 4. 建议的下一步（按顺序）

### A. ✅ 已完成：恢复设备
用户已重新进入 Android。

### B. ✅ 已完成：自动复位自保
- `aarch64/src/arch/psci.rs`：`SYSTEM_RESET`（功能号 `0x8400_0009`），conduit 按设备树
  `/psci/method` 选择（**QEMU virt 是 `hvc`，高通真机没有 `/psci` 节点 → 默认 `smc`**；
  选错指令会直接触发未定义异常，这一点已在 QEMU 上实测：写死 smc 时探针镜像 20 s 不复位，
  改成读设备树后 3049 ms 精确复位）
- 正常镜像：自检通过后 **30 s 自动复位**（`SAFETY_RESET_SECS`）；任何 `fail()` 路径
  3 s 后复位；panic 也是 3 s 后复位
- 效果：即使屏幕没亮，手机也会自己重启回 Android，不会再出现"黑屏像变砖"

### C. ✅ 已完成：最小探针镜像
- `make aarch64-probe-bootimg BOOT_TEMPLATE=... BOOT_DTB=...` → `mhk-probe-boot.img`
- 只读设备树判断 conduit，然后 3 s 后 PSCI 复位；不碰 MMU、显示、串口
- 判据：**`fastboot boot` 后设备在 ~5 s 内自动重启回 Android = LK 确实把控制权交给了内核**

### D. 待办：拿到第一条可观测通道（**这是当前唯一的关键阻塞**）
两条路，用户 2026-12-27 决定先暂停真机实验：
1. **UART（推荐，驱动已就绪）**：USB-TTL 接 debug 串口（`0x078af000`，115200 8N1），
   `feature = "uart-dm"` 已实现 TX（`src/arch/uart_dm.rs`，刻意不做初始化，沿用 LK 的配置）。
   真机构建默认带该特性，探针镜像会打印 `probe: kmain reached`。
   注意手机 UART 是 **1.8V** 电平：用 5V USB-TTL 时要加电平转换，或让桥片跑 3.3V
2. **盲写 MDSS/DSI**：不经外部硬件，直接初始化 msm8937 的 MDSS + DSI PHY +
   ILI9881C 面板（DTB 里有 `qcom,mdss-dsi-*` 全套参数），但全程无反馈，
   每次失败都要长按恢复

在此之前**不要再盲目试镜像布局**：没有观测通道，加再多变体也无法收敛。

### E. 恢复手机的方法（每次实验失败都要用）
长按电源 20 s → 插充电器等 2 分钟 → 按电源开机；仍黑则电源+音量下 15 s 进 fastboot
再 `fastboot reboot`。`fastboot boot` 不写分区，系统与数据始终安全。
---

## 5. 踩过的坑（**不要重复踩**）

1. **`.bss` 清零会抹掉早先存入的值**：boot.S 若在 BSS 清零前把 DTB 指针写进 `.bss` 里的静态变量，会被清零。做法：先放 `x19`，BSS 清完再 `str`。
2. **FDT 路径拼接**：根节点路径已是 `/`，子节点补充时不要再加斜杠（否则 `//memory@...` 匹配不上）。
3. **rust-lld 不认 `--defsym` 覆盖脚本里已定义的符号**（`DEFINED()` 三元式会被默认值覆盖）。真机基址改用独立脚本 `link-phone.ld` 先赋值再 `INCLUDE link.ld`。
4. **cargo 不跟踪链接脚本变化**：`Makefile` 的 `aarch64` 目标每次 `touch aarch64/src/main.rs` 强制重编。
5. **LK 把 DTB 紧接 kernel 摆放**：镜像必须补齐到 ≥ 运行时足迹。当前补到 256 KiB（`.bss` + 64 KiB 栈约 124 KiB），否则设备树会盖掉栈。
6. **arm64 Image 的 `text_offset`**：QEMU 按它决定装载地址（0x80000 → RAM+0x80000）；有些 LK 也会据此重定位，所以真机脚本设成 `0x8000`（= kernel_addr − RAM 基址 0x80000000），两种解释都落在 0x80008000。
7. **手机上不能碰 PL011**：MSM8937 没有这个设备，写 0x09000000 会触发外部中止，而在控制台就绪前那等于全盲。当前逻辑：只有 `/chosen/stdout-path` 含 `pl011` 才初始化串口；手机 DTB 没有 `/chosen`，因此串口完全禁用。
8. **MDP 是 DMA master**：写完帧缓冲必须 `DC CVAC` clean 整帧（Cache line 64 B），否则屏幕不更新。
9. **仓库根的 `[unstable] build-std`**（给自定义目标准备）会污染主机三元组的构建，报 `E0152 duplicate lang item`。因此 `tools/mkbootimg` **不用 cargo**，Makefile 里直接 `rustc -O --edition 2024`。
10. **PowerShell 的 `>` 会写 UTF-16**，`adb exec-out ... > file` 会损坏二进制。必须 `cmd /c "adb exec-out cat ... > file"`。
11. **Windows 上 `adb shell` 的引号**：外层用双引号、`grep` 模式用单引号，否则 PowerShell 会把 `|` 拆开交给设备 shell（用户已经踩过一次）。
12. **开发机没有 sudo**：`qemu-system-aarch64`、`fastboot`、`dtc` 都是从 Debian 包解包到 `/tmp`（`/tmp/qemu-arm/root/usr/bin`、`/tmp/fbroot/usr/bin`、`/tmp/dtc/root/usr/bin`），**重启后会消失**，需要重做或用 `make aarch64-test` 前确认 PATH。

---

## 6. QCDT 表格式（mkbootimg 已实现，供参考/排错）

```
header (32 B, 小端):
  magic "QCDT"(0x51504454) | total_size | header_size=32 | dt_entry_size=32
  | dt_entry_count | dt_entries_offset=32 | page_size(=boot image page) | version=0
entry (32 B each): dt_size | dt_offset | id | rev | custom[4]（v0 填 0）
布局: header(32) + entries(32*n) + DTB（page 对齐）
```
条目按 DTB 根的 `qcom,msm-id`（大端 u32 对：id, soc-rev）与 `qcom,board-id`（首元素为 board id）生成，同一份 DTB 被多个条目复用。LK 用 `board_platform_id()`/`board_target_id()` 匹配 `id`/`rev`。

---

## 7. 约束与偏好（用户明确要求）

- **只用 `fastboot boot`，不许刷分区**，除非用户明确同意；原厂 `stock-boot.img` 已留存可随时还原
- 事后说明与代码注释用**中文**
- 必须**实跑**验证（QEMU 或真机），不接受"编译过了就算通过"
- x86 主线任何 cargo 操作前先 `make user`
- 不要编造接口能力；设备侧事实以 DTB / 实测输出为准

---

## 8. 交接时的仓库状态

- 分支 `master`，本地领先 `origin/master` 1 个提交（`59d518a` 未推送）
- 未提交：`aarch64/`、`tools/`、`tests/aarch64-boot.sh` 新增；`Makefile`/`README*`/`CHANGELOG.md`/`.gitignore` 修改
- 建议提交信息风格（仓库惯例，见 `.trae/rules/git-commit-message.md`）：
  `feat(aarch64): 真机引导骨架——设备树/QCDT 打包/帧缓冲终端`
- 版本号仍是 `0.4.0`；AArch64 阶段尚未定版本、未打 tag
