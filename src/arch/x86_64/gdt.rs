//! 全局描述符表（GDT）与任务状态段（TSS）。
use spin::Once;
use x86_64::VirtAddr;
use x86_64::instructions::segmentation::{CS, DS, ES, SS, Segment};
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;

/// 双重故障处理使用的 IST（中断栈表）槽位。
pub const DOUBLE_FAULT_IST_INDEX: u16 = 0;

static TSS: Once<TaskStateSegment> = Once::new();
static GDT: Once<(GlobalDescriptorTable, Selectors)> = Once::new();

struct Selectors {
    code: SegmentSelector,
    data: SegmentSelector,
    tss: SegmentSelector,
}

/// 构建 GDT/TSS 并加载到 CPU。
pub fn init() {
    let tss = TSS.call_once(|| {
        let mut tss = TaskStateSegment::new();
        tss.interrupt_stack_table[usize::from(DOUBLE_FAULT_IST_INDEX)] = {
            const STACK_SIZE: usize = 4096 * 5;
            static DF_STACK: [u8; STACK_SIZE] = [0; STACK_SIZE];
            let stack_start = VirtAddr::from_ptr(&raw const DF_STACK);
            let stack_end = stack_start + STACK_SIZE as u64;
            // TODO: 为每个线程分配独立的内核栈
            stack_end
        };
        tss
    });

    let gdt = GDT.call_once(|| {
        let mut gdt = GlobalDescriptorTable::new();
        let code = gdt.add_entry(Descriptor::kernel_code_segment());
        let data = gdt.add_entry(Descriptor::kernel_data_segment());
        let tss_sel = gdt.add_entry(Descriptor::tss_segment(tss));
        (
            gdt,
            Selectors {
                code,
                data,
                tss: tss_sel,
            },
        )
    });

    gdt.0.load();
    unsafe {
        CS::set_reg(gdt.1.code);
        DS::set_reg(gdt.1.data);
        ES::set_reg(gdt.1.data);
        SS::set_reg(gdt.1.data);
        load_tss(gdt.1.tss);
    }
}

/// 设置 TSS 的 RSP0：ring3 -> ring0 陷入时 CPU 自动加载的内核栈顶。
///
/// 由调度器在每次切换线程前调用，指向目标线程自己的内核栈顶。
/// TSS 尚未建立（架构层初始化前调用）时静默忽略。
pub fn set_privilege_stack(rsp0: VirtAddr) {
    let Some(tss) = TSS.get() else {
        return;
    };
    // SAFETY: TSS 位于 'static 的 Once 中，地址稳定；结构体为
    // `repr(C, packed(4))`，VirtAddr 字段可能未按 8 字节对齐，
    // 因此必须用 write_unaligned 而不是引用赋值。
    unsafe {
        let tss = tss as *const TaskStateSegment as *mut TaskStateSegment;
        let field = core::ptr::addr_of_mut!((*tss).privilege_stack_table) as *mut VirtAddr;
        field.write_unaligned(rsp0);
    }
}
