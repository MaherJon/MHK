//! 通道命名注册表：服务发现与访问权限校验的唯一入口。
//!
//! 没有注册表时，服务之间只能靠全局 `static` 直接抓住对方的通道
//! ——那等于「人人拥有全部权限」。注册表把「名字 → 端点」的解析
//! 集中起来，并在解析时校验连接方申请的权限位，为后续的用户态
//! capability 传递留出落点。
//!
//! TODO: 注册表本身也应有 ACL（谁能注册哪个名字），目前只有通道侧权限。
use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::ipc::channel::Channel;
use crate::sync::spinlock::SpinLock;

/// 通道访问权限位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rights(u8);

impl Rights {
    /// 允许发送。
    pub const SEND: Rights = Rights(0b01);
    /// 允许接收。
    pub const RECV: Rights = Rights(0b10);
    /// 收发双向。
    pub const ALL: Rights = Rights(0b11);

    /// 是否包含 `wanted` 要求的全部权限位。
    pub const fn contains(self, wanted: Rights) -> bool {
        self.0 & wanted.0 == wanted.0
    }

    /// 原始位（诊断/日志用）。
    pub const fn bits(self) -> u8 {
        self.0
    }
}

impl core::ops::BitOr for Rights {
    type Output = Rights;

    fn bitor(self, rhs: Rights) -> Rights {
        Rights(self.0 | rhs.0)
    }
}

/// 注册/连接失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// 名字未注册。
    NotFound,
    /// 名字已被占用。
    Duplicate,
    /// 申请的权限超出通道声明的 ACL。
    AccessDenied,
}

/// 一条注册项。
struct Entry {
    name: &'static str,
    channel: &'static Channel,
    rights: Rights,
}

/// 注册表本体。
///
/// 当前只在任务上下文访问（中断处理器不解析名字），仍统一用
/// `lock_irqsave`：与调度器同一条纪律，避免将来把查询搬进中断时
/// 退化成一个单核死锁点。
static REGISTRY: SpinLock<Vec<Entry>> = SpinLock::new(Vec::new());

/// 注册一个命名通道，返回其静态端点。
///
/// 端点用 `Box::leak` 静态化：注册表要把它交给任意任务长期持有，
/// 生命周期必须与内核一致（通道本身没有释放语义）。
pub fn register(
    name: &'static str,
    capacity: usize,
    rights: Rights,
) -> Result<&'static Channel, Error> {
    if lookup_entry(name).is_some() {
        return Err(Error::Duplicate);
    }
    // 分配放在注册表锁外：堆锁与注册表锁的嵌套顺序越少越好
    let channel: &'static Channel = Box::leak(Box::new(Channel::new(name, capacity)));
    REGISTRY.lock_irqsave().push(Entry {
        name,
        channel,
        rights,
    });
    log::info!(
        "ipc registry: `{name}` registered (capacity {capacity}, rights {:#04b})",
        rights.bits()
    );
    Ok(channel)
}

/// 按名字查找通道端点（不做权限校验，仅用于内核内部/诊断）。
pub fn lookup(name: &str) -> Option<&'static Channel> {
    lookup_entry(name).map(|e| e.channel)
}

/// 按名字连接通道，并校验申请的权限位。
pub fn connect(name: &str, wanted: Rights) -> Result<&'static Channel, Error> {
    let entry = lookup_entry(name).ok_or(Error::NotFound)?;
    if !entry.rights.contains(wanted) {
        return Err(Error::AccessDenied);
    }
    Ok(entry.channel)
}

/// 已注册通道数量（诊断用）。
pub fn count() -> usize {
    REGISTRY.lock_irqsave().len()
}

/// 查表（把锁的持有范围限制在复制出 `Entry` 的三行内）。
fn lookup_entry(name: &str) -> Option<Entry> {
    let entries = REGISTRY.lock_irqsave();
    entries.iter().find(|e| e.name == name).map(|e| Entry {
        name: e.name,
        channel: e.channel,
        rights: e.rights,
    })
}
