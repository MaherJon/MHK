# MHK (MAHE Kernel)

[中文](README.md) | [English](README.en.md) | [Русский](README.ru.md)

> Current version: **0.4.0** · License: GPL-3.0-only · Platform: x86_64 (`no_std`, pure Rust)
> · AArch64 device bring-up (Redmi Note 5A / MSM8937, in progress)

An x86_64 microkernel for the MAHE brand. Design goal: the kernel keeps only the
three things that cannot be avoided — **address spaces, threads, IPC** — while
everything else (console, drivers, file systems) runs as services on a message loop.

Since 0.2.0 the kernel also hosts an **in-kernel agent runtime**: agent
scheduling, lifecycle management, instruction execution and state maintenance all
happen inside the kernel, so the whole agent path (create → schedule → execute →
message passing → block/wake → terminate/reap) completes without a single
user-space component.

## Features

- **Microkernel structure**: only address spaces, threads, IPC and the agent
  runtime live in kernel mode; services talk exclusively through messages.
- **Preemptive scheduling**: real context switches at the tail of timer/keyboard
  interrupts; `Context` saves `RFLAGS` so the "interrupts disabled" state never
  leaks into the next thread.
- **ring3 user space**: privilege drop via `iretq`, kernel entry via `int 0x80`;
  each process owns an L4 page table and the scheduler switches CR3 before running it.
- **IPC and synchronization**: bounded message channels (blocking/timed),
  a naming registry with rights bits, zero-copy shared-frame payloads, sleeping Mutex.
- **Read-only VFS and fd table**: compile-time ramfs (`/etc/motd`, `/readme.txt`,
  `/bin/*`, `/dev/{null,tty,console}`) plus a per-process fd table; on the Linux ABI
  `open/read/fstat/getdents64` work directly, and glibc's `opendir/readdir` and the
  shell's `ls`/`cat` take the same path.
- **In-kernel agent runtime**: fixed-size bytecode VM, agent state machine, bounded
  mailboxes, time-sliced scheduling, lifecycle API (start/suspend/resume/kill/reap),
  cumulative statistics.
- **Observability**: linear framebuffer terminal (VBE + 8x8 font, VGA text fallback),
  full serial log, `ps` / `agents` control plane, headless QEMU integration tests,
  micro benchmarks.
- **Trilingual docs + release gates**: Chinese/English/Russian READMEs with identical
  structure; CI covers build, format, Clippy, integration tests, benchmarks,
  version consistency and tag validation.

## Architecture

| Module | Responsibility |
|---|---|
| `src/arch` | GDT/TSS (with ring3 segments), IDT and exceptions, 8259 PIC, context switch and `iretq` into user mode (`global_asm`) |
| `src/memory` | Bitmap physical frame allocator, page tables (`OffsetPageTable`), growable kernel heap, `AddressSpace` (maps user pages into a chosen L4) |
| `src/sync` | Ticket spinlock (with `lock_irqsave`), generic wait queue, sleeping Mutex |
| `src/task` | Thread objects (kernel/user entries), round-robin scheduler, block/wake, timed waits (sleep queue), micro benchmarks |
| `src/process` | Process objects and registry, ELF64 loader, ramdisk (embedded user programs looked up by name) |
| `src/vfs` | Read-only ramfs (compile-time node table, derived directories, path normalization) and the per-process fd table |
| `src/ipc` | Bounded message channels (blocking/timed), naming registry with rights, zero-copy shared frames |
| `src/syscall` | `int 0x80` assembly stub, register frame, syscall dispatch |
| `src/agent` | **In-kernel agent runtime**: agent objects/state machine, bytecode VM, agent scheduler, kernel-only demo and benchmark |
| `src/server` | Kernel-side service registration (example: console channel) |
| `src/utils` | Console device layer (serial + framebuffer terminal/VGA fallback), VBE mode setup, logging, panic output |
| `user/` | Standalone user-space package (console service, shell/init, hello example) plus `fs/` with the ramfs texts |

Boot order: logging → GDT/IDT/PIC → frames/page tables/heap → framebuffer terminal →
task/process subsystems → **read-only VFS and fd table** → **agent runtime
(self-test + runner thread)** → service registration → load console and shell from
ramdisk (user-space init) → IPC demo → **in-kernel agent demo** → idle loop
(`check_resched` + `hlt`).

## In-kernel agent runtime

The essential difference between an agent and a thread is its **saved state**: a
thread's state is a stack, an agent's state is `pc + 8 registers + mailbox`. The
latter is inherently snapshot-able, countable and can be taken over by the kernel at
any instruction boundary, so suspend/migrate/account/destroy are just small struct
operations — no stack frame save/restore.

| Concern | Implementation |
|---|---|
| Objects and state machine | `src/agent/agent.rs`: `Agent`, `AgentId`, `AgentState`, `BlockKind` |
| Instructions and execution engine | `src/agent/vm.rs`: fixed 8-byte instructions, 20 opcodes, quantum execution |
| Scheduling and lifecycle | `src/agent/sched.rs`: ready queue, mailbox delivery, runner thread, statistics |
| Demo and driver | `src/agent/demo.rs`: three kernel-only bytecode programs plus a bounded-wait driver |
| Benchmark | `src/agent/bench.rs`: instruction throughput and quantum cost (`--features bench`) |

**State machine**:

```text
Created --start--> Ready --dispatch--> Running --+-- quantum done --> Ready
                     ^                          +-- yield --------> Ready
                     |                          +-- recv/sleep ---> Blocked
                     |                          +-- halt ---------> Terminated
                     |                          +-- kill ---------> Terminated
                     +----resume----- Suspended <--suspend-- (Created/Ready/Blocked)
                                     Blocked --send--> Ready (mailbox waiters only)
```

**Instruction set** (8 bytes each: `op:8 + a:8 + b:8 + imm:32`):

| Instruction | Semantics | Instruction | Semantics |
|---|---|---|---|
| `nop` | no operation | `jmp imm` | `pc = imm` |
| `movi a, imm` | `r[a] = imm` | `jz a, imm` | jump if `r[a] == 0` |
| `mov a, b` | `r[a] = r[b]` | `jnz a, imm` | jump if `r[a] != 0` |
| `add/sub/mul` | arithmetic (wrapping) | `emit a` | print `r[a]` to the console |
| `and/or/xor` | bitwise ops | `send a, imm` | send `r[a]` to agent `imm` |
| `shl/shr` | shifts | `recv a` | `r[a] = mailbox.pop()` (blocks when empty) |
| `yield` | give up the quantum | `sleep imm` | sleep `imm` timer ticks |
| `halt` | terminate (exit code = `r0`) | | |

**Scheduling and bounds**:

- The runner thread (`agent-runner`) is an ordinary kernel thread taking part in
  preemptive round-robin: it yields every 8 quanta, so user-space services never starve.
- One quantum is 32 instructions; **no registry lock is held while executing**, and
  messages arriving during a quantum go to a `deferred` queue that is drained
  afterwards — otherwise `emit` inside an agent would nest console locks under the
  registry lock.
- Every resource is bounded: at most 64 agents, 256 instructions per program,
  32 mailbox slots (overflow is dropped and counted). The kernel has no unbounded
  memory-growth path.
- Logging always happens outside locks (`log_line` falls back to `try_lock` with
  interrupts disabled, so logging while holding a lock may be dropped).

**Kernel-only demo** (runs at boot, no user space involved):

```text
[agent] runtime: kernel-space scheduler (quantum 32 instructions, 8 registers, mailbox cap 32, max 256 instructions/program)
[agent] selftest: 14/14 checks passed
[agent] spawned `collector` (id 3, 9 instructions, state created)
[agent] demo started (worker#4, collector#3, pulse#5)
[agent] collector#3 emit 14
[agent] worker#4 halted (code 0, 16 instructions)
[agent] demo done: 6 dispatches, 32 instructions, 5 messages (0 dropped), 2 halts, 0 faults, 1 live
```

`worker` blocks on its mailbox and forwards doubled values; `collector` sums them and
exits; `pulse` wakes on a timer, prints three times and then stays silent while still
being woken in the background (its blocked state remains visible in `agents`).
After the demo the shell's `agents` command keeps showing live kernel agent states.

## User space and system calls

- **Entry**: `iretq` builds a return frame and drops to ring3
  (`arch::x86_64::usermode`), triggered by the thread trampoline on first dispatch;
  the scheduler installs the thread's kernel stack top into `TSS.RSP0`.
- **Trap**: `int 0x80` (reuses the IDT, gate DPL=3). The assembly stub saves all 15
  general-purpose registers and *then* enables interrupts before dispatching —
  otherwise a spinlock inside a syscall could deadlock against a thread preempted
  while holding it on a single core.
- **Isolation**: one L4 page table per process; `AddressSpace::new` copies the kernel
  high-half entries (and low-half kernel entries), user mappings live in 16–32 TiB
  (L4 index 32) with `USER_ACCESSIBLE`, so they never leak into another process. The
  scheduler rewrites CR3 before switching.

| Nr | Call | Description |
|---|---|---|
| 0 | `write(ptr, len)` | write user memory to the log (kernel prefixes with `[user]`) |
| 1 | `exit(code)` | terminate the current thread and return to the scheduler |
| 2 | `ipc_recv(name, name_len, buf, cap)` | non-blocking receive from a named channel (payload copied into the user buffer) |
| 3 | `wait(name, name_len)` | block until the channel has a message |
| 4 | `key_read()` | non-blocking decode of one key press |
| 5 | `yield()` | give up the CPU |
| 6 | `wait_key()` | block until a key arrives (keyboard interrupt wakeup) |
| 7 | `console_write(ptr, len)` | raw write to the console (screen + serial, no log prefix) |
| 8 | `spawn(name, name_len)` | start a user program by ramdisk name, return its pid |
| 9 | `ps(buf, cap)` | write the process list (`pid name` per line) into a user buffer |
| 10 | `getpid()` | current process pid |
| 11 | `agents(buf, cap)` | write the kernel agent list into a user buffer (read-only control plane) |

### Synchronization and IPC conventions

- **Lock division of labour**: `SpinLock` only for "disable interrupts + a few
  instructions" critical sections; `Mutex` parks the thread in a wait queue when
  contended (may hold the lock across `yield_now` and long IPC calls). `Mutex` is
  forbidden in interrupt context (nobody could schedule the sleeper).
- **No lost wakeups**: waiters register first, then re-check the condition; wakers set
  state before waking. If `wake` arrives before `block_current`, the scheduler records
  it in `pending_wakes`.
- **Timed waits**: `Channel::receive_timeout` / `send_timeout` register both the channel
  wait queue and a scheduler deadline before blocking, so either event wakes the
  thread; the timer interrupt moves expired threads back to the ready queue in `tick`.
- **Service discovery**: tasks never hold another task's channel directly; they
  `connect` by name and the registry checks `SEND`/`RECV` rights; messages carry a
  `sender` field.
- **Zero copy**: small messages use `Payload::Inline` (copied with the message);
  large ones use `Payload::Shared` — the sender allocates a 4 KiB physical frame,
  fills it and delivers only a reference-counted handle, so both sides read the same
  memory and the frame is returned with the last handle. One frame per block (the
  bitmap allocator does not guarantee contiguity); larger payloads are chained by the
  caller.
- **Switch discipline**: `schedule()` / `block_current()` keep interrupts disabled from
  taking the scheduler lock until `switch_context` completes — during that window
  `running` already points at the next thread while the CPU still sits on the current
  stack, and a preemption there would make two threads share one stack.

## Linux ABI compatibility (GCC / glibc)

The kernel runs **real glibc programs statically linked by the host gcc**
(`gcc -static -no-pie`), not a compatibility stub of our own. A second trap
path lives next to `int 0x80`:

- **Entry**: `EFER.SCE`, `LSTAR` = `linux_syscall_entry`, `SFMASK` clears
  `IF/TF/DF/AC/NT`. `syscall` does not switch stacks, so the entry saves the
  user `rsp` and swaps to the thread's kernel stack top (written by the
  scheduler before every switch). The return path builds an `iretq` frame
  instead of using `sysretq`, whose GDT ordering requirement is not worth it.
- **ABI**: Linux numbers and negative errno; arguments in
  `rdi, rsi, rdx, r10, r8, r9`. Implemented: `read`/`write`/`writev`,
  `mmap`/`munmap`/`mprotect`, `brk`, `arch_prctl` (`FS` base = thread TLS),
  `clock_gettime`/`gettimeofday`/`nanosleep`, `uname`, `getpid`/`gettid`/
  `getppid`, `rt_sig*` (recorded, not delivered), `futex` (single-threaded
  pass-through), `getrandom`, `getrlimit`/`prlimit64`, `exit_group`, and the
  file calls `openat`/`open`/`close`/`pread64`/`lseek`/`fstat`/`newfstatat`/
  `getdents64`/`dup*`/`fcntl`/`access`/`ioctl`/`getcwd`, which land on the
  kernel VFS and the process fd table (next section).
- **Initial process state**: after ELF loading the stack follows the Linux
  layout (`argc`/`argv`/`envp` plus `auxv` with `AT_PAGESZ`, `AT_PHDR`,
  `AT_PHENT`, `AT_PHNUM`, `AT_ENTRY`, `AT_RANDOM`, `AT_EXECFN`,
  `AT_PLATFORM`, `AT_CLKTCK`), and all general registers are zeroed before
  entering ring3 (`execve` semantics; glibc's `_start` relies on `rdx == 0`).
- **Low-address loading**: small-code-model static binaries must be linked
  below 4 GiB, so `glibc-hello` is linked at `0x2000_0000` (512 MiB) inside
  the low user window; isolation comes from copy-on-write cloning of the
  page-table subtrees shared with the kernel.
- **SSE**: host glibc emits `movd`/`movaps`, so the kernel sets
  `CR4.OSFXSR | OSXMMEXCPT` and clears `CR0.EM/TS` at boot.

Acceptance (`make linux-compat`, headless QEMU):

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

The script also asserts that the serial log contains no
`[linux] unknown syscall`, `EXCEPTION:` or `PANIC` — the layer is not allowed
to hide errors. Unimplemented parts (real signal delivery, `fork`/`execve`,
writable file systems) return `-ENOSYS`/`-EROFS`/`-ENOENT` explicitly.

## File system and fd table (VFS)

The 0.4.0 kernel VFS is a **read-only ramfs**, but a real one rather than a demo stub:

| Concern | Implementation |
|---|---|
| Node table | `src/vfs/mod.rs`: compile-time table whose contents come from `user/fs/*.txt` (`include_bytes!`) and the ramdisk program images |
| Directories | Not maintained separately: the parent of a path is the path minus its last component, so `/`, `/etc`, `/bin`, `/dev` can never disagree with the file table |
| Paths | Normalized (`.`, `..`, repeated slashes); there is no cwd, relative paths resolve against the root |
| Devices | `/dev/null` (reads EOF, discards writes), `/dev/tty` and `/dev/console` (read keyboard, write console) |
| fd table | One `FdTable` per process (32 slots), with 0/1/2 installed at process creation; `dup`/`dup2`/`dup3`/`fcntl` all operate on it |
| Errors | Writing a regular file `EROFS`, opening a directory for write `EISDIR`, `read` on a directory `EISDIR`, closed fd `EBADF`, missing path `ENOENT` |

Both ABIs share the same table: glibc's `open("/etc/motd")` and the shell's
`cat /etc/motd` both go through `vfs::lookup` and that process's fd table.
`struct stat` and `linux_dirent64` are filled in the x86_64 layout; because
`fstat` reports a character device and `ioctl(TCGETS)` succeeds, stdout is
automatically **line buffered**, so `printf` output appears line by line.

Boundaries (kept in code, not papered over in prose):

- read-only: `O_CREAT` returns `-EROFS`, there is no block device and no write-back;
- the tty is raw: `read` returns one byte at a time with no line discipline or echo,
  `TCGETS` honestly reports zero flags, and `TCSETS*` succeeds without changing anything;
- `S2b` (file capabilities in a user-space service) needs **bidirectional IPC** first:
  user space currently only has `ipc_recv`/`wait`, so this release keeps the VFS in
  the kernel and leaves S2b on the roadmap.

### Closing out the glibc stage (0.4.0)

The staged GNU-compatibility goal is reached: a static glibc program starts in ring3
(0.3.0) and can open, read, `fstat` and `readdir` files through the read-only VFS and
its fd table (0.4.0). The following are **explicitly deferred** to later stages:

- signals: `rt_sigaction`/`rt_sigprocmask`/`sigaltstack` are recorded, not delivered;
- processes: no `fork`/`vfork`/`clone`/`execve`/`wait4`, so no child processes;
- files: read-only (`EROFS`), no block device, pipes, sockets, `/proc` or `statx`;
- scheduling: `futex` is a no-op for single-threaded programs, there is no real wait.

The next step does not add more x86_64 system calls. It starts the hardware stage:
an **AArch64 backend and a physical boot on the Redmi Note 5A (MSM8937)**, using
`fastboot boot` (no partition writes); the first milestone is lighting up the display.

## AArch64 device bring-up (in progress)

The main line is still x86_64. `aarch64/` is a parallel bring-up package whose goal is
moving the same kernel onto a Xiaomi Redmi Note 5A (MSM8937, bootloader unlocked, rooted),
with **lighting up the display** as the first milestone. It is a separate workspace
because the target triple, linker script, boot assembly and board wiring differ
completely.

What is in place for booting today:

- 64-byte arm64 Image header (shared by QEMU `-kernel` and the Android boot image
  kernel section), EL2→EL1 drop, a 16-entry exception vector table
- MMU: 39-bit VA, 4 KiB granule, low 1 GiB mapped as Device memory (peripheral
  registers must not be cached), the rest as normal memory
- device tree parsing: `/memory`, `/chosen`, `/reserved-memory` (including LK's
  continuous-splash framebuffer) and `/psci`
- **framebuffer text console**: writes straight into the splash carveout LK leaves
  behind, so kernel logs land on the panel; a **black box** mirrors the same log to
  the tail of that carveout for post-reset forensics
- two serial backends: PL011 on QEMU, Qualcomm UART DM on the phone
  (`feature = "uart-dm"`, reusing the 115200 8N1 setup LK already programmed)
- **self-recovery**: automatic reset back to Android 3 s after any failure and 30 s
  after the self-test (PSCI, with the APSS watchdog as a fallback) so a hung kernel
  never leaves the phone sitting on a black screen

```bash
make aarch64            # build and convert to an arm64 Linux Image
make aarch64-run        # boot under QEMU virt (cortex-a53)
make aarch64-test       # 9 headless assertions: EL1/MMU/DTB/timer/BRK/raster/self-test
```

The phone image is packed by `tools/mkbootimg` (Rust, no python) using the stock
boot.img as a template, and is **byte-for-byte the same layout** as the stock one:
v0 header, page 2048, kernel section = `gzip(Image)` + raw FDT (the classic
`Image.gz-dtb`; LK gunzips the stream and then looks for the FDT magic right after it).

```bash
make aarch64-bootimg BOOT_TEMPLATE=/path/to/stock-boot.img BOOT_DTB=/path/to/fdt.dtb
fastboot boot aarch64/target/mhk-boot.img
```

`fastboot boot` loads the image into RAM only — no partition is written and a reboot
restores the stock system. Status: the image now passes LK's device-tree check and
gets control transferred, but the panel stays dark and neither PSCI nor the watchdog
reset takes effect yet. The next step is wiring the debug UART (driver is ready) to
get the first log line, then bringing up MDSS/DSI to light the panel. Device facts,
pitfalls and the roadmap live in [HANDOFF-ugglite.md](HANDOFF-ugglite.md).

## Quick start

Prerequisites: `rustup`, `qemu-system-x86_64`, `git`.

```bash
rustup toolchain install                                   # reads rust-toolchain.toml
cargo install bootimage --version '^0.10'                  # needed to build bootable images
make run                                                    # build and boot in QEMU
```

> **Build order**: the kernel embeds the `user/` artifacts into its ramdisk via
> `include_bytes!`, so user programs must be built first (`make user`). The
> `check`/`build`/`run` targets already depend on it; run `make user` once before a
> manual `cargo check` / `cargo bootimage`, otherwise the kernel build fails on missing files.

Common commands (see [Makefile](Makefile)):

| Command | Purpose |
|---|---|
| `make user` | Build user programs (`user/`, separate workspace, produces console/shell/hello) |
| `make check` | `make user` + `cargo check`, fastest type check |
| `make build` / `make release` | Build a debug / release bootable image |
| `make run` | Boot in QEMU |
| `make debug` | Boot QEMU with a GDB stub (`-s -S`) |
| `make selftest` | Two busy-loop threads to verify in-interrupt preemption |
| `make ipc-selftest` | Verify registry/blocking channels/timeouts/sleeping Mutex |
| `make test` | Headless QEMU integration test (injects keys, asserts serial markers) |
| `make glibc-hello` | Build the two glibc acceptance programs with the host gcc (`target/linux/glibc-{hello,filetest}`) |
| `make linux-compat` | Linux ABI + VFS acceptance: glibc programs run in ring3, read files and exit cleanly |
| `make bench` | Micro benchmarks on a release image: syscall round trip, context switch, agent throughput |
| `make version-check` | Verify version consistency across Cargo/README/CHANGELOG |
| `make fmt` / `make lint` | Format check / Clippy (kernel + user programs) |
| `make aarch64` / `aarch64-run` / `aarch64-test` | AArch64: build a Linux Image / boot under QEMU / headless assertions |
| `make aarch64-bootimg` / `aarch64-probe-bootimg` | Pack a phone boot image (`Image.gz-dtb` layout) / minimal probe image |
| `make mkbootimg` / `mkbootimg-test` | Build the host packing tool / its unit tests |

## Console and shell

The kernel switches the display to a 1280x800x32 **linear framebuffer** through
VBE(dispi) and renders an 80x50 character grid with an 8x8 bitmap font (scrolling,
backspace, clear, log-level colours). Without VBE (e.g. real hardware) it falls back
to VGA text mode; **the serial port always receives a full copy**, so headless tests
only look at COM1.

Two ramdisk programs start in order:

- `console`: IPC message-loop example that prints messages from the kernel
  (including a 4 KiB shared-frame payload);
- `shell` (user-space init): interactive terminal with `help` / `ps` / `agents` /
  `spawn <name>` / `ls [dir]` / `cat <file>` / `echo` / `clear` / `pid`.
  `spawn hello` starts the hello example; `ls`/`cat` use the Linux ABI and the
  kernel fd table.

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

Key path: the keyboard interrupt queues decoded characters and wakes the shell thread
blocked in `SYS_WAIT_KEY` (`pending_wakes` guarantees no lost "wake before block").

## Tests and benchmarks

The headless QEMU integration test (`make test`) drives the shell through QEMU monitor
`sendkey` injection and asserts serial output: framebuffer ready, `int 0x80` from
ring3, IPC and zero-copy payloads, agent self-test 14/14, agent demo and timer wakeup,
`ps`/`agents` output, the exit code of `spawn hello`, and the directory entries and
file contents that `ls /etc` / `cat /etc/motd` read through the kernel VFS; it also
asserts that no `FAILED` / `[agent] fault` / `PANIC` marker appears.

The Linux ABI acceptance (`make linux-compat`) boots a separate image built with
the `linux-compat` feature: the first program checks the startup surface (`brk`
registration, printf, exit code), the second (`filetest`) checks the VFS and fd
table (`fstat` size, `read` contents, `EBADF` after close, `isatty`, `readdir`,
`ENOENT` for a missing path), and any unknown syscall or CPU exception is rejected.

Micro benchmarks (`make bench`, release image, TSC cycles, order of magnitude only;
values vary per machine):

```text
[bench] agent: 52 cycles per instruction (640000 instructions)
[bench] agent dispatch: 1675 cycles per 32-instruction quantum (VM only)
[bench] context switch: 2168 cycles per yield round trip (10000 round trips)
[bench] syscall: 881 cycles per int 0x80 round trip (10000 calls)
```

## Directory layout

```text
src/
  arch/x86_64/   gdt.rs idt.rs interrupts.rs context.rs usermode.rs
  memory/        frame_allocator.rs paging.rs heap.rs
  task/          thread.rs scheduler.rs selftest.rs bench.rs
  process/       mod.rs elf.rs ramdisk.rs
  vfs/           mod.rs (read-only ramfs node table, path normalization, per-process fd table)
  ipc/           channel.rs registry.rs shared.rs selftest.rs
  agent/         agent.rs vm.rs sched.rs demo.rs bench.rs
  sync/          spinlock.rs waitqueue.rs mutex.rs
  syscall/       mod.rs (int 0x80 stub and dispatch)
  linux/         mod.rs entry.rs stack.rs (Linux ABI: syscall entry, dispatch, initial stack)
  server/        console_server.rs
  utils/         console.rs framebuffer.rs logger.rs panic.rs
user/                        User-space package (no_std, own workspace)
  src/lib.rs                 Shared library: syscall wrappers and line buffer
  src/main.rs                Console service (IPC message loop)
  src/bin/shell.rs           Shell / user-space init
  src/bin/hello.rs           Minimal example program
  fs/                        ramfs texts (motd.txt / readme.txt, embedded at build time)
  user.ld                    Linker script (base = USER_PROGRAM_BASE)
  x86_64-user.json           User-space target spec
  glibc/hello.c              Linux ABI acceptance program (host gcc, static glibc)
  glibc/filetest.c           VFS + fd table acceptance program (open/read/fstat/readdir)
aarch64/                     AArch64 bring-up package (separate workspace)
  src/boot.S                 Image header, boot assembly, exception vectors
  src/arch/                  PL011 UART, MMU, exception dispatch, generic timer
  link.ld                    Linker script (base overridable via --defsym; 0x80008000 on the phone)
tools/mkbootimg/             Host tool: pack/inspect Android boot images (Rust, no python)
tests/               Headless QEMU tests: integration.sh, linux-compat.sh, aarch64-boot.sh
.github/workflows/   CI (build/format/Clippy/integration/bench/version/release)
x86_64-blog_os.json  Kernel target spec (no_std, soft float, redzone off)
.cargo/config.toml   build-std, JSON target, QEMU runner
```

## Release process

1. Sync versions: kernel and user `Cargo.toml`, the "current version" line in all three
   READMEs, and a new `CHANGELOG.md` entry; `make version-check` verifies consistency.
2. Full verification: `make user` → `make fmt` → `make lint` → `make test` →
   `make bench` (optionally `make selftest` / `make ipc-selftest`).
3. Tag: `v<major>.<minor>.<patch>` (e.g. `v0.2.0`); CI validates that the tag matches
   the `Cargo.toml` version and builds/archives the release image as an artifact.

## Roadmap

- [x] **P0 Baseline**: reproducible build, Makefile, CI, unified MHK branding
- [x] **P1 Preemptive scheduling**: in-interrupt switches, `RFLAGS` save, dead-thread reaping, `TSS.RSP0`
- [x] **P2 IPC/sync**: wait queues, sleeping Mutex, naming registry with rights, zero-copy shared frames
- [x] **P3 User space**: ring3 segments and `int 0x80`, processes with private address spaces, ramdisk + ELF loading
- [x] **P4 Observability/ecosystem**: framebuffer terminal, user-space shell/init, headless tests and benchmarks
- [x] **P5 Capability push-down**: in-kernel agent runtime (scheduling/lifecycle/bytecode execution/state maintenance), trilingual docs, CI release gates, 0.2.0 release
- [x] **P6 GNU compatibility**: Linux ABI layer — `syscall` entry, Linux numbers and errno, `auxv`/TLS/`brk`/anonymous `mmap`, copy-on-write low-address user mappings, SSE enablement; a **real glibc** program statically linked by the host gcc runs in ring3 and exits cleanly (0.3.0)
- [x] **P7 VFS and fd table**: read-only ramfs (compile-time node table, derived directories, path normalization), per-process fd table, Linux file syscalls; glibc's `opendir/readdir` and the shell's `ls`/`cat` share one path (0.4.0)
- [ ] **P8 Planned**: bidirectional IPC and a user-space file service (S2b), writable file systems, agent capabilities and quotas, process crash isolation and restart, SMP support

### User-space shell and POSIX compatibility route

Today's shell is a minimal single-process ring3 implementation (builtins plus a key path)
with no files, file descriptors or process creation. "Run real bash" is not a one-step
goal: bash needs a file system, an fd table, `fork`/`execve`/`wait4`, signal delivery and
a tty/termios layer at the same time. The order below keeps every step demonstrable:

| Stage | Content | Depends on |
|---|---|---|
| **S1 shell 2.0** | Pipelines, input/output redirection, `;`/`&&` chaining, environment variables, history and line editing, `cd`/`ls`; still ring3 Rust, file operations go to a file service over IPC | Existing IPC + `spawn` |
| **S2 VFS service + fd table** | S2a (done in 0.4.0): in-kernel read-only ramfs + per-process fd table + Linux file syscalls; S2b: move file capabilities into a user-space service, leaving only `fd → endpoint` forwarding in the kernel | S1; S2b also needs bidirectional IPC |
| **S3 POSIX subset** | On top of the already working Linux ABI, add `open`/`stat`/`ioctl`/`fork`/`execve`/`wait4`/`signal`, tty/termios and zombie reaping; get `ash`/`busybox` running first | S2 + signal delivery |
| **S4 real bash** | On top of S3, fill in readline details and job control (process groups, `SIGTSTP`/`SIGCONT`, `tcsetpgrp`) | S3 |

Rationale: S1/S2 make service-based files and the shell experience solid, S3 first gets
statically linked libc programs running on the existing ABI (0.3.0 covered
`syscall`/`auxv`/TLS/`brk`/`mmap`, 0.4.0 adds the read-only VFS and fd table, i.e. S2a),
then uses `ash` to validate the ABI while keeping the libc surface small, and bash comes
last — otherwise you would debug a file system, signals and readline three unknowns at
once. S2b needs the IPC to become bidirectional first (user space currently only has
`ipc_recv`/`wait`) before file capabilities can move out of the kernel.
S1–S4 only extend user space and the IPC boundary, so the microkernel boundary
(kernel does address spaces/threads/IPC/agents only) stays intact.

## License

Licensed under the GNU General Public License v3.0 (GPL-3.0-only); see [LICENSE](LICENSE).
