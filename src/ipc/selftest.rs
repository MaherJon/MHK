//! IPC 与同步原语自检（`--features ipc-selftest`）。
//!
//! 覆盖 P2 落地的四项能力，每项都以日志给出可判读的结论：
//! 1. **命名注册表**：未知名字 → `NotFound`，权限不足 → `AccessDenied`，
//!    重名注册 → `Duplicate`；
//! 2. **阻塞通道**：容量小于消息数，生产者必然阻塞；消费者校验顺序、
//!    载荷与 `sender` 字段，并检查等待队列无残留登记；
//! 3. **定时等待**：空通道 `receive_timeout` 到点返回 None，满通道
//!    `send_timeout` 到点退回消息，腾出空间后定时发送成功；
//! 4. **睡眠式 Mutex**：临界区内主动 `yield_now`（自旋锁在此必死锁），
//!    两个线程各累加 N 次，最终计数必须精确等于 2N；
//! 5. **零拷贝**：发送方把图案写进共享帧，接收方看到的必须是同一块物理帧
//!    （地址相同、内容一致），且帧在两个句柄都释放后才回收。
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::ipc::channel::{Message, Payload};
use crate::ipc::registry::{self, Error, Rights};
use crate::ipc::shared::{BLOCK_SIZE, SharedBuf};
use crate::memory::frame_allocator;
use crate::sync::Mutex;
use crate::task::scheduler;

/// 阻塞演示通道：容量刻意小于消息数，逼出发送方阻塞。
const DATA_CHANNEL: &str = "selftest.data";
const DATA_CAPACITY: usize = 4;
const MESSAGES: usize = 20;

/// 定时演示通道：一个保持为空，一个容量为 1（填满后测发送超时）。
const EMPTY_CHANNEL: &str = "selftest.idle";
const FULL_CHANNEL: &str = "selftest.full";
const FULL_CAPACITY: usize = 1;

/// 零拷贝演示通道（容量 1 足够：发送方只投递一个帧句柄）。
const SHARED_CHANNEL: &str = "selftest.shared";

/// 超时窗口（时钟节拍，PIT ~18.2Hz 下约 165ms）。
const TIMEOUT_TICKS: u64 = 3;

/// 互斥量演示：线程数与每线程累加次数。
const MUTEX_WORKERS: usize = 2;
const MUTEX_ROUNDS: u64 = 50;

/// 计数器：临界区内主动让出 CPU（睡眠式 Mutex 允许，自旋锁会死锁）。
static COUNTER: Mutex<u64> = Mutex::new(0);
/// 已完成的互斥量线程数（最后一个线程负责汇总）。
static MUTEX_DONE: AtomicUsize = AtomicUsize::new(0);
/// 生产者线程标识（消费者据此校验消息的 `sender` 字段）。
static PRODUCER: AtomicU64 = AtomicU64::new(0);
/// 零拷贝发送方登记的帧地址（接收方据此判断是否同一块内存）。
static SHARED_ADDR: AtomicU64 = AtomicU64::new(0);
static SHARED_PHYS: AtomicU64 = AtomicU64::new(0);

/// 启动全部自检线程（在服务注册之后、进入主循环之前调用）。
pub fn run() {
    log::info!("[ipc-selftest] start: registry / blocking channel / timeout / mutex / zero-copy");

    registry::register(DATA_CHANNEL, DATA_CAPACITY, Rights::ALL).expect("register data channel");
    registry::register(EMPTY_CHANNEL, DATA_CAPACITY, Rights::ALL).expect("register idle channel");
    registry::register(FULL_CHANNEL, FULL_CAPACITY, Rights::ALL).expect("register full channel");
    registry::register(SHARED_CHANNEL, 1, Rights::ALL).expect("register shared channel");

    check_registry();
    // 帧计数必须在单线程下测量：共享帧线程会并发分配帧
    check_shared_frame_lifecycle();

    scheduler::spawn("ipc-producer", producer);
    scheduler::spawn("ipc-consumer", consumer);
    scheduler::spawn("ipc-timeout", timeout_check);
    scheduler::spawn("mtx-a", mutex_a);
    scheduler::spawn("mtx-b", mutex_b);
    scheduler::spawn("ipc-shared-tx", shared_producer);
    scheduler::spawn("ipc-shared-rx", shared_consumer);
}

/// 注册表语义：名字解析、权限位与重名保护。
fn check_registry() {
    match registry::connect("no.such.channel", Rights::SEND) {
        Err(Error::NotFound) => log::info!("[ipc-selftest] registry: unknown name rejected"),
        _ => log::error!("[ipc-selftest] registry: unknown name NOT rejected"),
    }

    const SEND_ONLY: &str = "selftest.sendonly";
    registry::register(SEND_ONLY, 1, Rights::SEND).expect("register send-only channel");

    match registry::connect(SEND_ONLY, Rights::RECV) {
        Err(Error::AccessDenied) => log::info!("[ipc-selftest] registry: RECV on send-only denied"),
        _ => log::error!("[ipc-selftest] registry: RECV on send-only NOT denied"),
    }
    match registry::register(SEND_ONLY, 1, Rights::ALL) {
        Err(Error::Duplicate) => log::info!("[ipc-selftest] registry: duplicate name rejected"),
        _ => log::error!("[ipc-selftest] registry: duplicate name NOT rejected"),
    }

    match registry::connect(DATA_CHANNEL, Rights::SEND | Rights::RECV) {
        Ok(channel) => log::info!(
            "[ipc-selftest] registry: `{}` connected ({} channels registered)",
            channel.name(),
            registry::count()
        ),
        Err(_) => log::error!("[ipc-selftest] registry: connect to data channel failed"),
    }
}

/// 生产者：容量小于消息数，因此会在通道满时阻塞，直到消费者取走消息。
fn producer() {
    let me = scheduler::current_id();
    PRODUCER.store(me.0, Ordering::Release);
    let channel = registry::connect(DATA_CHANNEL, Rights::SEND).expect("producer connect");
    for i in 0..MESSAGES {
        channel.send_from_current(&[i as u8]);
    }
    log::info!(
        "[ipc-selftest] producer: {MESSAGES} messages sent through capacity {DATA_CAPACITY} \
         (blocked on backpressure)"
    );
}

/// 消费者：校验顺序、载荷与发送方身份，并确认等待队列没有残留登记。
fn consumer() {
    let channel = registry::connect(DATA_CHANNEL, Rights::RECV).expect("consumer connect");
    let mut sender = 0u64;
    let mut ok = true;
    for i in 0..MESSAGES {
        let message = channel.receive();
        if message.payload_len() != 1 || message.payload_bytes()[0] != i as u8 {
            ok = false;
            log::error!(
                "[ipc-selftest] consumer: message {i} payload mismatch ({:?})",
                message.payload_bytes()
            );
        }
        if i == 0 {
            sender = message.sender;
        } else if message.sender != sender {
            ok = false;
            log::error!(
                "[ipc-selftest] consumer: message {i} sender {} != {sender}",
                message.sender
            );
        }
    }

    let expected_sender = PRODUCER.load(Ordering::Acquire);
    if sender == 0 || sender != expected_sender {
        ok = false;
        log::error!(
            "[ipc-selftest] consumer: sender not carried (got {sender}, producer {expected_sender})"
        );
    }
    let stale = channel.send_waiter_count() + channel.recv_waiter_count();
    if stale != 0 {
        ok = false;
        log::error!("[ipc-selftest] consumer: {stale} stale waiter(s) left behind");
    }
    if ok {
        log::info!(
            "[ipc-selftest] consumer: {MESSAGES} messages in order from sender {sender}, \
             no stale waiters"
        );
    }
}

/// 定时等待：空通道接收超时、满通道发送超时、腾空后发送成功。
fn timeout_check() {
    let idle = registry::lookup(EMPTY_CHANNEL).expect("idle channel");
    let start = scheduler::ticks();
    let received = idle.receive_timeout(TIMEOUT_TICKS);
    let waited = scheduler::ticks() - start;
    if received.is_some() {
        log::error!("[ipc-selftest] timeout: empty channel returned a message");
    } else if waited < TIMEOUT_TICKS {
        log::error!("[ipc-selftest] timeout: receive gave up after {waited} ticks (too early)");
    } else {
        log::info!(
            "[ipc-selftest] timeout: receive on empty channel returned None after {waited} ticks"
        );
    }

    let full = registry::lookup(FULL_CHANNEL).expect("full channel");
    full.send(Message::from_bytes(0, b"filler"));
    let start = scheduler::ticks();
    let rejected = full.send_timeout(Message::from_bytes(0, b"late"), TIMEOUT_TICKS);
    let waited = scheduler::ticks() - start;
    match rejected {
        Err(message) if waited >= TIMEOUT_TICKS && message.payload_bytes() == b"late" => {
            log::info!(
                "[ipc-selftest] timeout: send on full channel returned the message after {waited} ticks"
            )
        }
        Ok(()) => log::error!("[ipc-selftest] timeout: send on full channel succeeded"),
        Err(_) => {
            log::error!("[ipc-selftest] timeout: send gave up after {waited} ticks (unexpected)")
        }
    }

    let _ = full.try_receive();
    match full.send_timeout(Message::from_bytes(0, b"fits"), TIMEOUT_TICKS) {
        Ok(()) => log::info!("[ipc-selftest] timeout: send succeeded once space was freed"),
        Err(_) => log::error!("[ipc-selftest] timeout: send failed with free space"),
    }
}

/// 互斥量工作线程：持锁期间主动让出 CPU，制造真实的交错。
fn mutex_worker() {
    for _ in 0..MUTEX_ROUNDS {
        let mut counter = COUNTER.lock();
        let value = *counter;
        // 自旋锁在这里拿到锁后被切走会让对端永久自旋；睡眠式 Mutex 下
        // 对端会挂到等待队列上，等我们 unlock 时被唤醒
        scheduler::yield_now();
        *counter = value + 1;
    }

    let finished = MUTEX_DONE.fetch_add(1, Ordering::AcqRel) + 1;
    if finished < MUTEX_WORKERS {
        return;
    }
    let total = *COUNTER.lock();
    let expected = MUTEX_WORKERS as u64 * MUTEX_ROUNDS;
    if total == expected {
        log::info!(
            "[ipc-selftest] mutex: {MUTEX_WORKERS}×{MUTEX_ROUNDS} increments with yield inside \
             critical sections, counter {total}/{expected}"
        );
    } else {
        log::error!("[ipc-selftest] mutex: lost updates, counter {total} != {expected}");
    }
}

fn mutex_a() {
    mutex_worker();
}

fn mutex_b() {
    mutex_worker();
}

// ---------------------------------------------------------------------------
// 零拷贝：共享帧块
// ---------------------------------------------------------------------------

/// 共享帧的引用计数语义：分配多一帧、共享期间不释放、最后一个句柄释放后归还。
fn check_shared_frame_lifecycle() {
    // 预热：先分配再释放一次，避免把 `Arc` 本体的堆扩容算进帧差值
    drop(SharedBuf::new(BLOCK_SIZE).expect("shared frame warm-up"));

    let before = frame_allocator::allocated_frames();
    let first = SharedBuf::new(BLOCK_SIZE).expect("shared frame alloc");
    let after_alloc = frame_allocator::allocated_frames();
    let second = first.clone();
    drop(first);
    let after_share_drop = frame_allocator::allocated_frames();
    drop(second);
    let after_all = frame_allocator::allocated_frames();

    if after_alloc != before + 1 {
        log::error!(
            "[ipc-selftest] shared: a block should hold exactly 1 frame ({before} -> {after_alloc})"
        );
    } else if after_share_drop != after_alloc {
        log::error!("[ipc-selftest] shared: frame released while still referenced");
    } else if after_all != before {
        log::error!("[ipc-selftest] shared: frame leaked after last handle dropped");
    } else {
        log::info!(
            "[ipc-selftest] shared: frame held while referenced, reclaimed after last handle \
             ({before} -> {after_alloc} -> {after_all})"
        );
    }
}

/// 发送方：把图案写进共享帧，然后只投递句柄。
fn shared_producer() {
    let mut buf = SharedBuf::new(BLOCK_SIZE).expect("alloc shared frame");
    let addr = buf.addr() as u64;
    let phys = buf.phys_addr();
    {
        let slice = buf
            .as_mut_slice()
            .expect("shared frame is exclusive before it is sent");
        for (i, byte) in slice.iter_mut().enumerate() {
            *byte = (i % 251) as u8;
        }
    }
    SHARED_ADDR.store(addr, Ordering::Release);
    SHARED_PHYS.store(phys, Ordering::Release);

    let channel = registry::connect(SHARED_CHANNEL, Rights::SEND).expect("shared connect");
    channel.send(Message::from_shared(scheduler::current_id().0, buf));
    log::info!(
        "[ipc-selftest] zero-copy: {BLOCK_SIZE} bytes written to frame phys {phys:#x} \
         and passed as a handle"
    );
}

/// 接收方：必须看到**同一块**物理帧，字节不得错位。
fn shared_consumer() {
    let channel = registry::connect(SHARED_CHANNEL, Rights::RECV).expect("shared connect");
    let message = channel.receive();
    let Payload::Shared(buf) = &message.payload else {
        log::error!("[ipc-selftest] zero-copy: payload is not shared");
        return;
    };

    let expected_phys = SHARED_PHYS.load(Ordering::Acquire);
    let expected_addr = SHARED_ADDR.load(Ordering::Acquire);
    if buf.phys_addr() != expected_phys || buf.addr() as u64 != expected_addr {
        log::error!(
            "[ipc-selftest] zero-copy: receiver got another frame (phys {:#x} != {expected_phys:#x}) \
             — the payload was copied",
            buf.phys_addr()
        );
        return;
    }

    match buf
        .as_slice()
        .iter()
        .enumerate()
        .find(|(i, byte)| **byte != (*i % 251) as u8)
    {
        Some((i, _)) => log::error!("[ipc-selftest] zero-copy: byte {i} corrupted"),
        None => log::info!(
            "[ipc-selftest] zero-copy: receiver reads the same frame phys {:#x} ({} bytes, {} refs) \
             — no copy",
            buf.phys_addr(),
            buf.len(),
            buf.ref_count()
        ),
    }
}
