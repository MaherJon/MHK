//! MHK shell —— 用户态 init 进程。
//!
//! 职责：读键盘、行编辑（回显/退格）、按名字启动 ramdisk 里的用户程序
//! （`spawn` 系统调用）、列出进程（`ps`）。它自身跑在 ring3，所有 I/O 都
//! 通过 `int 0x80`；按键来自内核的按键队列（`SYS_WAIT_KEY` 挂起等待，
//! 键盘中断负责唤醒）。
#![no_std]
#![no_main]

use core::panic::PanicInfo;

use mhk_user::{
    Line, O_DIRECTORY, O_RDONLY, agents, close, exit, failed, fd_write, getdents, getpid, key_read,
    open, ps, read, spawn, wait_key, write,
};

/// 单行命令的最大长度（超出部分丢弃）。
const LINE_MAX: usize = 128;
/// `ps` 输出缓冲区大小。
const LIST_MAX: usize = 512;
/// `agents` 输出缓冲区大小。
const AGENTS_MAX: usize = 512;
/// 目录项缓冲区大小（一次 `getdents64` 的容量）。
const DIRENTS_MAX: usize = 512;
/// `cat` 单次读取块大小。
const CAT_CHUNK: usize = 256;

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
    } else if cmd == b"ls" {
        list_dir(trim(args));
    } else if cmd == b"cat" {
        cat_file(trim(args));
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
    write(b"  ls [dir]      list a directory through the kernel VFS\n");
    write(b"  cat <file>    print a file through the kernel VFS\n");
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

/// `ls [dir]`：目录项来自内核 VFS（Linux `getdents64`）。
///
/// 打头两行 / 每个条目都直接写到控制台，不经过 `Line` 的 192 字节上限：
/// 目录条目再多也不会被静默截断。
fn list_dir(args: &[u8]) {
    let path: &[u8] = if args.is_empty() { b"/" } else { args };
    let fd = open(path, O_RDONLY | O_DIRECTORY);
    if failed(fd) {
        write(b"ls: cannot open directory\n");
        return;
    }
    write(b"ls ");
    write(path);
    write(b":\n");
    let mut buf = [0u8; DIRENTS_MAX];
    loop {
        let n = getdents(fd, &mut buf);
        if failed(n) || n == 0 {
            break;
        }
        let n = n as usize;
        let mut off = 0;
        while off + 19 <= n {
            // struct linux_dirent64：ino(8) off(8) reclen(2) type(1) name[]
            let rec = u16::from_le_bytes([buf[off + 16], buf[off + 17]]) as usize;
            if rec < 20 || off + rec > n {
                break;
            }
            let raw = &buf[off + 19..off + rec];
            let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            let name = &raw[..end];
            if !name.is_empty() && name != b"." && name != b".." {
                write(b"  ");
                write(name);
                if buf[off + 18] == 4 {
                    write(b"/"); // DT_DIR
                }
                write(b"\n");
            }
            off += rec;
        }
    }
    close(fd);
}

/// `cat <file>`：逐块读取普通文件，原样写到 stdout（fd 1 = tty）。
fn cat_file(args: &[u8]) {
    if args.is_empty() {
        write(b"usage: cat <file>\n");
        return;
    }
    let fd = open(args, O_RDONLY);
    if failed(fd) {
        write(b"cat: cannot open file\n");
        return;
    }
    let mut buf = [0u8; CAT_CHUNK];
    let mut last = b'\n';
    loop {
        let n = read(fd, &mut buf);
        if failed(n) || n == 0 {
            break;
        }
        let chunk = &buf[..n as usize];
        fd_write(1, chunk);
        last = chunk[chunk.len() - 1];
    }
    close(fd);
    if last != b'\n' {
        write(b"\n");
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
