//! 最小 FDT（设备树）解析。
//!
//! 真机上内核拿不到任何「板级常量」：RAM 布局、debug 串口、LK 连续 splash 的
//! 帧缓冲地址，统统只能从引导器经 x0 传进来的设备树里读。QEMU `virt` 也会
//! 传一份标准设备树，所以这段代码在模拟器里就能验证。
//!
//! 实现上不建树：直接在 FDT 的 token 流上走一遍，节点路径拼在栈上的定长缓冲里。
//! FDT 全是大端，属性名在字符串块、节点名在结构块，二者都在映射好的内存里，
//! 因此可以安全地把 `&str` 借出去（FDT 在系统生命周期内不会被回收）。
use core::cmp::min;

const FDT_MAGIC: u32 = 0xd00d_feed;
const TOK_BEGIN_NODE: u32 = 1;
const TOK_END_NODE: u32 = 2;
const TOK_PROP: u32 = 3;
const TOK_NOP: u32 = 4;
const TOK_END: u32 = 9;

/// 保留内存区最多记录几个（真机上一般 6~8 个）。
const MAX_REGIONS: usize = 8;
/// 节点路径缓冲长度。
const PATH_MAX: usize = 192;

pub struct Fdt<'a> {
    data: &'a [u8],
    off_struct: usize,
    size_struct: usize,
    off_strings: usize,
    size_strings: usize,
}

/// 引导阶段要用到的设备树信息。
pub struct Info<'a> {
    /// 第一段普通内存（`/memory` 的 `reg`）。
    pub memory: Option<(u64, u64)>,
    /// LK 连续 splash 的帧缓冲（`/reserved-memory/*splash*` 的 `reg`）。
    pub splash: Option<(&'a str, u64, u64)>,
    /// 保留内存区清单（名字, 起址, 长度）。
    pub reserved: [(Option<&'a str>, u64, u64); MAX_REGIONS],
    pub reserved_len: usize,
    /// `/chosen` 的 `bootargs` 与 `stdout-path`。
    pub bootargs: Option<&'a str>,
    pub stdout_path: Option<&'a str>,
    /// `/psci` 的 `method`（`hvc` / `smc`），决定复位指令用哪条。
    pub psci_method: Option<&'a str>,
}

impl<'a> Default for Info<'a> {
    fn default() -> Self {
        Info {
            memory: None,
            splash: None,
            reserved: [(None, 0, 0); MAX_REGIONS],
            reserved_len: 0,
            bootargs: None,
            stdout_path: None,
            psci_method: None,
        }
    }
}

impl<'a> Fdt<'a> {
    /// 从引导器给的物理地址取设备树（地址为 0 或 magic 不对时返回 None）。
    pub fn new(ptr: u64) -> Option<Fdt<'static>> {
        if ptr == 0 {
            return None;
        }
        // SAFETY: 引导器保证该地址处是一份有效的 FDT（恒等映射，始终可访问），
        // 且它不会在系统运行期间被回收
        let header = unsafe { core::slice::from_raw_parts(ptr as *const u8, 40) };
        let be = |off: usize| u32::from_be_bytes(header[off..off + 4].try_into().unwrap());
        if be(0) != FDT_MAGIC {
            return None;
        }
        let totalsize = be(4) as usize;
        // 合理性检查：太小的头、或大得离谱的镜像都不当成有效设备树
        if !(40..=16 << 20).contains(&totalsize) {
            return None;
        }
        let data = unsafe { core::slice::from_raw_parts(ptr as *const u8, totalsize) };
        let fdt = Fdt {
            data,
            off_struct: be(8) as usize,
            size_struct: be(36) as usize,
            off_strings: be(12) as usize,
            size_strings: be(32) as usize,
        };
        Some(fdt)
    }

    /// 走一遍结构块，收集引导阶段要用的信息。
    pub fn scan(&self) -> Info<'a> {
        let mut info = Info::default();
        let mut path = [0u8; PATH_MAX];
        let mut path_len = 1usize;
        path[0] = b'/';
        let mut parents = [1usize; 16];
        let mut depth = 0usize;

        // #address-cells / #size-cells：根节点默认 2/1（规范默认值），
        // reserved-memory 若自己声明则覆盖它自己的子节点
        let mut root_cells = (2usize, 1usize);
        let mut rm_cells = (2usize, 2usize);
        let mut node_name: Option<&'a str> = None;

        let struct_end = min(self.off_struct + self.size_struct, self.data.len());
        let strings_end = min(self.off_strings + self.size_strings, self.data.len());
        let mut off = self.off_struct;

        while off + 4 <= struct_end {
            let token = be32(self.data, off);
            off += 4;
            match token {
                TOK_BEGIN_NODE => {
                    let Some(name) = cstr(self.data, off, struct_end) else {
                        break;
                    };
                    off = align4(off + name.len() + 1);
                    node_name = Some(name);
                    if depth < parents.len() {
                        parents[depth] = path_len;
                    }
                    depth += 1;
                    if !name.is_empty() && path_len + name.len() + 1 < PATH_MAX {
                        // 根节点的路径就是 "/"，不要再补一个斜杠
                        if path_len > 1 {
                            path[path_len] = b'/';
                            path_len += 1;
                        }
                        path[path_len..path_len + name.len()].copy_from_slice(name.as_bytes());
                        path_len += name.len();
                    }
                }
                TOK_END_NODE => {
                    if depth > 0 {
                        depth -= 1;
                        path_len = parents[depth];
                    }
                    node_name = None;
                }
                TOK_PROP => {
                    if off + 8 > struct_end {
                        break;
                    }
                    let len = be32(self.data, off) as usize;
                    let nameoff = be32(self.data, off + 4) as usize;
                    off += 8;
                    if off + len > struct_end {
                        break;
                    }
                    let value = &self.data[off..off + len];
                    off = align4(off + len);
                    let Some(name) = cstr(self.data, self.off_strings + nameoff, strings_end)
                    else {
                        continue;
                    };
                    let node = &path[..path_len];
                    handle_prop(
                        node,
                        name,
                        value,
                        node_name,
                        &mut info,
                        &mut root_cells,
                        &mut rm_cells,
                    );
                }
                TOK_NOP => {}
                TOK_END => break,
                _ => break,
            }
        }
        info
    }
}

fn handle_prop<'a>(
    node: &[u8],
    name: &'a str,
    value: &'a [u8],
    node_name: Option<&'a str>,
    info: &mut Info<'a>,
    root_cells: &mut (usize, usize),
    rm_cells: &mut (usize, usize),
) {
    // PSCI 的调用方式：QEMU virt 的 /psci 写的是 hvc，高通真机没有 /psci 节点
    // （默认按 smc 处理）。选错了指令会直接触发未定义异常，所以必须读设备树。
    if node_name == Some("psci") && name == "method" {
        let end = value.iter().position(|&b| b == 0).unwrap_or(value.len());
        info.psci_method = core::str::from_utf8(&value[..end]).ok();
        return;
    }
    // 根节点的地址/长度单元数，决定所有 `reg` 的解析方式
    if node == b"/" {
        match name {
            "#address-cells" => root_cells.0 = read_cells(value, 1) as usize,
            "#size-cells" => root_cells.1 = read_cells(value, 1) as usize,
            _ => {}
        }
        return;
    }
    if node == b"/reserved-memory" {
        match name {
            "#address-cells" => rm_cells.0 = read_cells(value, 1) as usize,
            "#size-cells" => rm_cells.1 = read_cells(value, 1) as usize,
            _ => {}
        }
        return;
    }
    if node == b"/chosen" {
        match name {
            "bootargs" => info.bootargs = Some(cstr_str(value)),
            "stdout-path" => info.stdout_path = Some(cstr_str(value)),
            _ => {}
        }
        return;
    }
    // /memory 或 /memory@<addr>：取第一段内存
    let is_memory =
        node == b"/memory" || (node.starts_with(b"/memory@") && !node[8..].contains(&b'/'));
    if is_memory && name == "reg" {
        if info.memory.is_none() {
            info.memory = read_reg(value, root_cells.0, root_cells.1);
        }
        return;
    }
    // /reserved-memory/<name>：保留区清单与 splash 帧缓冲
    if let Some(rest) = node.strip_prefix(b"/reserved-memory/".as_slice()) {
        if rest.contains(&b'/') || name != "reg" {
            return;
        }
        let Some((base, size)) = read_reg(value, rm_cells.0, rm_cells.1) else {
            return;
        };
        let region_name = node_name;
        if info.reserved_len < MAX_REGIONS {
            info.reserved[info.reserved_len] = (region_name, base, size);
            info.reserved_len += 1;
        }
        if let Some(region) = region_name
            && region.contains("splash")
        {
            info.splash = Some((region, base, size));
        }
    }
}

fn be32(data: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn align4(value: usize) -> usize {
    (value + 3) & !3
}

/// 从 `off` 读一个以 NUL 结尾的字符串。
fn cstr(data: &[u8], off: usize, end: usize) -> Option<&str> {
    if off >= end || off >= data.len() {
        return None;
    }
    let end = min(end, data.len());
    let len = data[off..end].iter().position(|&b| b == 0)?;
    core::str::from_utf8(&data[off..off + len]).ok()
}

/// 属性值当作字符串（去掉结尾 NUL）。
fn cstr_str(value: &[u8]) -> &str {
    let end = value.iter().position(|&b| b == 0).unwrap_or(value.len());
    core::str::from_utf8(&value[..end]).unwrap_or("")
}

/// 按单元数把大端属性值读成一个整数。
fn read_cells(value: &[u8], cells: usize) -> u64 {
    let mut out = 0u64;
    for i in 0..cells.min(value.len() / 4) {
        out = (out << 32) | be32(value, i * 4) as u64;
    }
    out
}

/// 解析 `reg` 的第一段（起址, 长度）。
fn read_reg(value: &[u8], addr_cells: usize, size_cells: usize) -> Option<(u64, u64)> {
    let addr_len = addr_cells * 4;
    let size_len = size_cells * 4;
    if value.len() < addr_len + size_len {
        return None;
    }
    Some((
        read_cells(value, addr_cells),
        read_cells(&value[addr_len..], size_cells),
    ))
}
