//! 只读虚拟文件系统（ramfs）+ 每进程文件描述符表。
//!
//! 设计取舍：
//! - 文件内容在**编译期**确定（`user/fs/` 的文本与 ramdisk 里的程序镜像），
//!   没有块设备、没有可写路径：写普通文件返回 `EROFS`。这是本阶段的真实
//!   边界，而不是「打不开也返回成功」的假兼容。
//! - 目录项由路径表推导（父目录 = 路径去掉最后一段），不维护独立的目录
//!   结构，因此 `/`、`/etc`、`/bin`、`/dev` 不可能与文件表不一致。
//! - fd 表属于进程（[`crate::process::Process`]）：VFS 只回答「这个路径是
//!   什么」，谁能看见哪些字节由进程自己的 fd 表决定，与 Linux 语义一致。
//!
//! 两条 ABI 共用这一层：Linux 侧是 `openat/read/fstat/getdents64`（glibc 可
//! 直接使用），MHK 侧的用户程序（shell 的 `ls`/`cat`）经由同一张 fd 表访问。

use alloc::string::String;
use alloc::vec::Vec;

/// 路径长度上限（超过按 `ENOENT` 处理，避免无界扫描）。
const PATH_MAX: usize = 256;

/// 节点类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 目录。
    Dir,
    /// 普通文件（只读）。
    File,
    /// 终端：读键盘、写控制台。
    Tty,
    /// `/dev/null`：读返回 EOF，写被丢弃。
    Null,
}

/// ramfs 里的一个节点（编译期常量）。
pub struct Node {
    /// 规范化后的绝对路径。
    pub path: &'static str,
    pub kind: Kind,
    /// inode 编号（对用户可见，用于 `st_ino`/`d_ino`）。
    pub inode: u64,
    /// `st_mode`（含文件类型位）。
    pub mode: u32,
    /// 普通文件内容；目录与设备为空。
    pub data: &'static [u8],
}

const fn dir(path: &'static str, inode: u64) -> Node {
    Node {
        path,
        kind: Kind::Dir,
        inode,
        mode: 0o040755,
        data: &[],
    }
}

const fn file(path: &'static str, inode: u64, data: &'static [u8], executable: bool) -> Node {
    Node {
        path,
        kind: Kind::File,
        inode,
        mode: if executable { 0o100555 } else { 0o100444 },
        data,
    }
}

const fn device(path: &'static str, inode: u64, kind: Kind) -> Node {
    Node {
        path,
        kind,
        inode,
        mode: 0o020666,
        data: &[],
    }
}

/// `/etc/motd` 的内容（构建期内嵌，改文本不需要改代码）。
static MOTD: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/user/fs/motd.txt"));
/// `/readme.txt` 的内容。
static README_TXT: &[u8] =
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/user/fs/readme.txt"));

/// 只读文件系统内容（顺序即 readdir 顺序：先目录，后子项）。
///
/// `/bin/*` 直接复用 ramdisk 的镜像字节：同一个 ELF 既能被 `spawn` 装载，
/// 也能被 `cat` 读出，两条路径看到的是同一份数据。
static NODES: &[Node] = &[
    dir("/", 1),
    dir("/dev", 2),
    dir("/etc", 3),
    dir("/bin", 4),
    device("/dev/null", 5, Kind::Null),
    device("/dev/tty", 6, Kind::Tty),
    device("/dev/console", 7, Kind::Tty),
    file("/etc/motd", 8, MOTD, false),
    file("/readme.txt", 9, README_TXT, false),
    file("/bin/hello", 10, crate::process::ramdisk::HELLO_IMAGE, true),
    #[cfg(feature = "linux-compat")]
    file(
        "/bin/glibc-hello",
        11,
        crate::process::ramdisk::GLIBC_HELLO_IMAGE,
        true,
    ),
    #[cfg(feature = "linux-compat")]
    file(
        "/bin/glibc-filetest",
        12,
        crate::process::ramdisk::GLIBC_FILETEST_IMAGE,
        true,
    ),
];

/// VFS 错误（由 Linux 层翻译成 errno，MHK 侧只关心成功/失败）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// 路径不存在。
    NotFound,
    /// fd 未打开。
    BadFd,
    /// fd 表已满。
    NoSpace,
    /// 目标是一个目录。
    IsDir,
    /// 目标不是目录。
    NotDir,
    /// 只读文件系统。
    ReadOnly,
    /// 参数非法。
    Invalid,
}

/// 初始化 VFS。
///
/// 只读 ramfs 是编译期常量表，没有运行期注册动作；这里输出一次清单，
/// 让启动日志本身就能证明「内核里有几个节点、fd 表有多大」。
pub fn init() {
    log::info!(
        "vfs ready: read-only ramfs, {} nodes, {} fds per process",
        NODES.len(),
        MAX_FDS
    );
}

/// 把路径规范化成绝对、无 `.`/`..`/重复斜杠的形式。
///
/// 本内核没有工作目录（[`crate::process`] 不为进程维护 cwd），因此相对
/// 路径按「相对根目录」解释；`..` 到根之后仍是根。
fn normalize(path: &str) -> Option<String> {
    if path.len() > PATH_MAX {
        return None;
    }
    let mut comps: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                comps.pop();
            }
            name => comps.push(name),
        }
    }
    let mut out = String::new();
    if comps.is_empty() {
        out.push('/');
    } else {
        for comp in comps {
            out.push('/');
            out.push_str(comp);
        }
    }
    Some(out)
}

/// 按路径查找节点（路径先规范化）。
pub fn lookup(path: &str) -> Result<&'static Node, Error> {
    let canonical = normalize(path).ok_or(Error::NotFound)?;
    NODES
        .iter()
        .find(|node| node.path == canonical)
        .ok_or(Error::NotFound)
}

/// 父目录路径：`/etc/motd` → `/etc`，`/etc` → `/`，`/` → `/`。
pub fn parent_path(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(idx) => &path[..idx],
    }
}

/// 目录的直接子项（按 [`NODES`] 顺序）。
pub fn children(dir: &str) -> Result<Vec<&'static Node>, Error> {
    let node = lookup(dir)?;
    if node.kind != Kind::Dir {
        return Err(Error::NotDir);
    }
    Ok(NODES
        .iter()
        .filter(|child| child.path != node.path && parent_path(child.path) == node.path)
        .collect())
}

// ---------------------------------------------------------------------------
// fd 表
// ---------------------------------------------------------------------------

/// 每进程最多同时打开的文件数（`RLIMIT_NOFILE` 报的也是这个量级）。
pub const MAX_FDS: usize = 32;

/// `open` 标志位（Linux 数值）。
pub const O_ACCMODE: u32 = 0o3;
pub const O_RDONLY: u32 = 0o0;
pub const O_WRONLY: u32 = 0o1;
pub const O_RDWR: u32 = 0o2;
pub const O_CREAT: u32 = 0o100;
pub const O_DIRECTORY: u32 = 0o200000;

/// fd 表里的一个打开文件。
///
/// `Copy` 是刻意的：`dup`/`fstat` 只需要复制几十字节的描述，不必持锁。
#[derive(Debug, Clone, Copy)]
pub struct OpenFile {
    pub kind: Kind,
    pub inode: u64,
    pub mode: u32,
    /// 普通文件内容（目录/设备为空）。
    pub data: &'static [u8],
    /// 目录路径（`getdents64` 用；普通文件为空串）。
    pub dir: &'static str,
    /// 读/写游标（目录为目录项索引）。
    pub offset: u64,
    /// `open` 时传入的标志（`O_ACCMODE` 决定读写权限）。
    pub flags: u32,
}

impl OpenFile {
    pub fn readable(&self) -> bool {
        self.flags & O_ACCMODE != O_WRONLY
    }

    pub fn writable(&self) -> bool {
        self.flags & O_ACCMODE != O_RDONLY
    }

    /// 文件大小（目录与设备报 0）。
    pub fn size(&self) -> u64 {
        match self.kind {
            Kind::File => self.data.len() as u64,
            _ => 0,
        }
    }
}

/// 每进程文件描述符表。
pub struct FdTable {
    slots: [Option<OpenFile>; MAX_FDS],
}

impl FdTable {
    pub const fn new() -> Self {
        FdTable {
            slots: [None; MAX_FDS],
        }
    }

    /// 安装标准输入/输出/错误：0 只读 tty，1/2 只写 tty。
    ///
    /// tty 的 inode 从 101 起，与 ramfs 的 inode 区间分开，`ls -i` 之类的
    /// 观察不会把 `/` 和设备混为一谈。
    pub fn init_stdio(&mut self) {
        let tty = |inode: u64, flags: u32| OpenFile {
            kind: Kind::Tty,
            inode,
            mode: 0o020620,
            data: &[],
            dir: "",
            offset: 0,
            flags,
        };
        self.slots[0] = Some(tty(101, O_RDONLY));
        self.slots[1] = Some(tty(102, O_WRONLY));
        self.slots[2] = Some(tty(103, O_WRONLY));
    }

    pub fn get(&self, fd: u64) -> Option<&OpenFile> {
        self.slots.get(fd as usize)?.as_ref()
    }

    pub fn get_mut(&mut self, fd: u64) -> Option<&mut OpenFile> {
        self.slots.get_mut(fd as usize)?.as_mut()
    }

    /// 关闭 fd；未打开返回 [`Error::BadFd`]。
    pub fn close(&mut self, fd: u64) -> Result<(), Error> {
        match self.slots.get_mut(fd as usize) {
            Some(slot) if slot.is_some() => {
                *slot = None;
                Ok(())
            }
            _ => Err(Error::BadFd),
        }
    }

    /// 打开一个节点，返回最小的空闲 fd。
    pub fn open(&mut self, node: &'static Node, flags: u32) -> Result<u64, Error> {
        let acc = flags & O_ACCMODE;
        let writable = acc == O_WRONLY || acc == O_RDWR;
        let entry = match node.kind {
            Kind::Dir => {
                if writable {
                    return Err(Error::IsDir);
                }
                OpenFile {
                    kind: Kind::Dir,
                    inode: node.inode,
                    mode: node.mode,
                    data: &[],
                    dir: node.path,
                    offset: 0,
                    flags,
                }
            }
            Kind::File => {
                // 只读 ramfs：普通文件不能以写方式打开
                if writable {
                    return Err(Error::ReadOnly);
                }
                OpenFile {
                    kind: Kind::File,
                    inode: node.inode,
                    mode: node.mode,
                    data: node.data,
                    dir: "",
                    offset: 0,
                    flags,
                }
            }
            Kind::Tty | Kind::Null => {
                if flags & O_DIRECTORY != 0 {
                    return Err(Error::NotDir);
                }
                OpenFile {
                    kind: node.kind,
                    inode: node.inode,
                    mode: node.mode,
                    data: &[],
                    dir: "",
                    offset: 0,
                    flags,
                }
            }
        };
        self.install(entry)
    }

    /// 复制一个已打开的描述到最小空闲 fd（`dup`/`F_DUPFD`）。
    pub fn dup(&mut self, fd: u64, min: u64) -> Result<u64, Error> {
        let file = *self.get(fd).ok_or(Error::BadFd)?;
        let from = usize::try_from(min).unwrap_or(MAX_FDS);
        let slot = (from..MAX_FDS)
            .find(|&i| self.slots[i].is_none())
            .ok_or(Error::NoSpace)?;
        self.slots[slot] = Some(file);
        Ok(slot as u64)
    }

    /// 复制到指定 fd（`dup2`/`dup3`），已占用则先关闭目标。
    pub fn dup_onto(&mut self, fd: u64, new: u64) -> Result<u64, Error> {
        let file = *self.get(fd).ok_or(Error::BadFd)?;
        if new as usize >= MAX_FDS {
            return Err(Error::BadFd);
        }
        if fd == new {
            return Ok(new);
        }
        self.slots[new as usize] = Some(file);
        Ok(new)
    }

    fn install(&mut self, file: OpenFile) -> Result<u64, Error> {
        let fd = self
            .slots
            .iter()
            .position(Option::is_none)
            .ok_or(Error::NoSpace)?;
        self.slots[fd] = Some(file);
        Ok(fd as u64)
    }
}

impl Default for FdTable {
    fn default() -> Self {
        Self::new()
    }
}
