//! 全局描述符表（GDT）与任务状态段（TSS）。
use spin::Once;
use x86_64::instructions::segmentation::{Segment, CS, DS, ES, SS};
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use x86_64::VirtAddr;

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
