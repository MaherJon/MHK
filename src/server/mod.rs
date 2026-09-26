//! 用户态服务（最小示例：控制台输出服务）。
pub mod console_server;

/// 注册所有内置服务。
pub fn init() {
    console_server::init();
}
