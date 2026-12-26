//! ramdisk：构建期内嵌的用户态程序镜像。
//!
//! 用户程序是独立 cargo 包（`user/`），内核在**编译期**用 `include_bytes!`
//! 把它的 release 产物嵌进自己的二进制：本阶段没有文件系统，ramdisk 就是
//! 「内核里的一段只读数据」，进程加载器直接从这段字节里解析 ELF。
//!
//! 名字是 [`crate::process::spawn_by_name`]（以及用户态 `spawn` 系统调用）
//! 的查找键；shell 因此可以按名字拉起 ramdisk 里的其它程序。
//!
//! **构建顺序耦合**：必须先 `make user`（即 `cd user && cargo build --release`），
//! 否则 `include_bytes!` 找不到文件、内核编译直接失败。Makefile 与 CI 都按
//! 此顺序编排；只跑 `cargo check` 前也要先构建用户程序。

/// 控制台服务镜像（IPC 消息循环示例）。
pub static CONSOLE_IMAGE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/user/target/x86_64-user/release/mhk_console"
));

/// 交互外壳镜像（用户态 init：读键盘、按名字启动其它程序）。
pub static SHELL_IMAGE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/user/target/x86_64-user/release/mhk_shell"
));

/// 最小示例程序镜像（启动后打印 pid 并以 0 退出）。
pub static HELLO_IMAGE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/user/target/x86_64-user/release/mhk_hello"
));

/// Linux ABI 验收镜像：主机 `gcc -static` 链接**真实 glibc** 的 hello。
///
/// 只有打开 `linux-compat` 特性时才嵌入（默认发布体积不受影响）；
/// 由 `make glibc-hello` 生成到 `target/linux/glibc-hello`。
#[cfg(feature = "linux-compat")]
pub static GLIBC_HELLO_IMAGE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/target/linux/glibc-hello"
));

/// Linux ABI 验收镜像（VFS）：同一条 gcc 静态链接命令产出的 filetest。
///
/// 它通过 glibc 的 `open`/`read`/`fstat`/`isatty`/`opendir` 访问内核只读
/// ramfs，验收 fd 表与目录项是否真的按 Linux 语义工作。
#[cfg(feature = "linux-compat")]
pub static GLIBC_FILETEST_IMAGE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/target/linux/glibc-filetest"
));

/// ramdisk 清单：(名字, 镜像)。
pub static IMAGES: &[(&str, &[u8])] = &[
    ("console", CONSOLE_IMAGE),
    ("shell", SHELL_IMAGE),
    ("hello", HELLO_IMAGE),
    #[cfg(feature = "linux-compat")]
    ("glibc-hello", GLIBC_HELLO_IMAGE),
    #[cfg(feature = "linux-compat")]
    ("glibc-filetest", GLIBC_FILETEST_IMAGE),
];

/// 按名字查找镜像；返回 ramdisk 里的名字（`'static`，可作进程名）与字节。
pub fn lookup(name: &str) -> Option<(&'static str, &'static [u8])> {
    IMAGES
        .iter()
        .find(|(entry, _)| *entry == name)
        .map(|(entry, image)| (*entry, *image))
}

/// ramdisk 内容清单：(名字, 字节数)。诊断用。
pub fn entries() -> alloc::vec::Vec<(&'static str, usize)> {
    IMAGES
        .iter()
        .map(|(name, image)| (*name, image.len()))
        .collect()
}
