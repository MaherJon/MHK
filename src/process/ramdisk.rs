//! ramdisk：构建期内嵌的用户态程序镜像。
//!
//! 用户程序是独立 cargo 包（`user/`），内核在**编译期**用 `include_bytes!`
//! 把它的 release 产物嵌进自己的二进制：本阶段没有文件系统，ramdisk 就是
//! 「内核里的一段只读数据」，进程加载器直接从这段字节里解析 ELF。
//!
//! **构建顺序耦合**：必须先 `make user`（即 `cd user && cargo build --release`），
//! 否则 `include_bytes!` 找不到文件、内核编译直接失败。Makefile 与 CI 都按
//! 此顺序编排；只跑 `cargo check` 前也要先构建用户程序。

/// 控制台服务镜像（`user/` 包的产物）。
pub static CONSOLE_IMAGE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/user/target/x86_64-user/release/mhk_console"
));

/// ramdisk 内容清单：(名字, 字节数)。诊断用。
pub fn entries() -> [(&'static str, usize); 1] {
    [("console", CONSOLE_IMAGE.len())]
}
