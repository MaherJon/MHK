//! MHK shell —— 用户态 init 进程。
//!
//! 职责：读键盘、行编辑（回显/退格）、按名字启动 ramdisk 里的用户程序
//! （`spawn` 系统调用）、列出进程（`ps`）。它自身跑在 ring3，所有 I/O 都
//! 通过 `int 0x80`；按键来自内核的按键队列（`SYS_WAIT_KEY` 挂起等待，
//! 键盘中断负责唤醒）。
#![no_std]
#![no_main]

use core::panic::PanicInfo;

use mhk_user::{Line, agents, exit, getpid, key_read, ps, spawn, wait_key, write};

/// 单行命令的最大长度（超出部分丢弃）。
const LINE_MAX: usize = 128;
/// `ps` 输出缓冲区大小。
const LIST_MAX: usize = 512;
/// `agents` 输出缓冲区大小。
const AGENTS_MAX: usize = 512;

/// 程序入口。
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let mut banner = Line::new();
    banner
        .push(b"[shell] init process running in ring3, pid ")
        .dec(getpid())
        .push(b"\n");
    banner.flush();
    write(b"[shell] type `help` for commands\n");
    prompt();

    let mut edit = Edit::new();
    loop {
        // 没有按键就挂起，由键盘中断唤醒
        wait_key();
        while let Some(key) = key_read() {
            if key == b'\r' || key == b'\n' {
                write(b"\n");
                run(edit.as_bytes());
                edit.clear();
                prompt();
            } else if key == 0x08 {
                // 退格：删掉一个字符，并用「空格 + 退格」把它从屏幕上擦掉
                if edit.pop() {
                    write(b"\x08 \x08");
                }
            } else if (0x20..=0x7e).contains(&key) && edit.push(key) {
                write(&[key]);
            }
            // 其它控制键（Tab / 方向键解码结果等）忽略
        }
    }
}

/// 打印提示符。
fn prompt() {
    write(b"MHK> ");
}

/// 执行一行命令。
fn run(line: &[u8]) {
    let line = trim(line);
    if line.is_empty() {
        return;
    }
    let (cmd, args) = split(line);

    if cmd == b"help" {
        help();
    } else if cmd == b"ps" {
        list_processes();
    } else if cmd == b"agents" {
        list_agents();
    } else if cmd == b"clear" {
        // 换页符由内核的帧缓冲终端解释为清屏
        write(b"\x0c");
    } else if cmd == b"spawn" {
        let name = trim(args);
        if name.is_empty() {
            write(b"usage: spawn <console|shell|hello>\n");
            return;
        }
        let mut out = Line::new();
        match spawn(name) {
            Some(pid) => {
                out.push(b"spawned `")
                    .push(name)
                    .push(b"` as pid ")
                    .dec(pid);
            }
            None => {
                out.push(b"no ramdisk program named `")
                    .push(name)
                    .push(b"`");
            }
        }
        out.push(b"\n").flush();
    } else if cmd == b"echo" {
        write(trim(args));
        write(b"\n");
    } else if cmd == b"pid" {
        let mut out = Line::new();
        out.push(b"pid ").dec(getpid()).push(b"\n").flush();
    } else {
        let mut out = Line::new();
        out.push(b"unknown command: `")
            .push(cmd)
            .push(b"` (try `help`)\n");
        out.flush();
    }
}

/// `help` 命令。
fn help() {
    write(b"commands:\n");
    write(b"  help          show this help\n");
    write(b"  ps            list processes\n");
    write(b"  agents        list kernel-space agents\n");
    write(b"  spawn <name>  start a ramdisk program (console/shell/hello)\n");
    write(b"  echo <text>   print text\n");
    write(b"  clear         clear the screen\n");
    write(b"  pid           print shell pid\n");
}

/// `ps` 命令：进程列表由内核填写（用户态只提供缓冲区）。
fn list_processes() {
    let mut buf = [0u8; LIST_MAX];
    match ps(&mut buf) {
        Some(n) => write(&buf[..n]),
        None => write(b"ps: syscall failed\n"),
    }
}

/// `agents` 命令：内核态 agent 列表（只读控制面）。
fn list_agents() {
    let mut buf = [0u8; AGENTS_MAX];
    match agents(&mut buf) {
        Some(n) => write(&buf[..n]),
        None => write(b"agents: syscall failed\n"),
    }
}

/// 去掉首尾空白。
fn trim(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    &bytes[start..end]
}

/// 在第一个空格处切成「命令」与「其余参数」。
fn split(line: &[u8]) -> (&[u8], &[u8]) {
    match line.iter().position(|&b| b == b' ') {
        Some(i) => (&line[..i], &line[i + 1..]),
        None => (line, &[]),
    }
}

/// 行编辑器：定长缓冲，满则拒收新字符。
struct Edit {
    buf: [u8; LINE_MAX],
    len: usize,
}

impl Edit {
    const fn new() -> Self {
        Edit {
            buf: [0; LINE_MAX],
            len: 0,
        }
    }

    /// 追加一个字符；缓冲区已满返回 false。
    fn push(&mut self, byte: u8) -> bool {
        if self.len >= self.buf.len() {
            return false;
        }
        self.buf[self.len] = byte;
        self.len += 1;
        true
    }

    /// 删除最后一个字符；行已空返回 false。
    fn pop(&mut self) -> bool {
        if self.len == 0 {
            return false;
        }
        self.len -= 1;
        true
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

/// panic 即异常退出。
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    write(b"[shell] panic\n");
    exit(1);
}
