//! # gdt.rs
//!
//! Sets up the *Global Descriptor Table* (GDT) and the *Task State Segment*
//! (TSS).
//!
//! ## Why a GDT is still needed in 64-bit mode
//!
//! On x86-64, segmentation is mostly disabled: the base and limit of a segment
//! are ignored. However, the CPU still *requires* that `CS` points to a valid
//! long-mode code segment descriptor. We also need a TSS descriptor because
//! the TSS provides the *Interrupt Stack Table* (IST): the kernel stack that
//! the CPU switches to when a specific interrupt (here: double fault) fires.
//! Without an IST stack, a double fault would overflow the current stack.

use alloc::boxed::Box;
use alloc::vec;
use spin::Once;
use x86_64::instructions::segmentation::{CS, DS, ES, SS};
use x86_64::instructions::segmentation::Segment;
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use x86_64::VirtAddr;

/// Stack size reserved for the double fault handler.
const DOUBLE_FAULT_STACK_SIZE: usize = 16 * 1024;

/// The IST index used by the double fault handler. Must match the value set in
/// `interrupts.rs`.
pub const DOUBLE_FAULT_IST_INDEX: u16 = 0;

/// Stores the built GDT. It must live for the whole kernel lifetime because
/// the CPU keeps a pointer to it (the `GDTR` register). `Once` guarantees it
/// is initialized exactly once.
static GDT: Once<GlobalDescriptorTable> = Once::new();

/// The segment selectors created by [`init`], for the `gdtinfo` command.
#[derive(Clone, Copy)]
pub struct GdtSelectors {
    pub code: SegmentSelector,
    pub data: SegmentSelector,
    pub tss: SegmentSelector,
}

static SELECTORS: Once<GdtSelectors> = Once::new();

/// Returns the GDT segment selectors.
pub fn selectors() -> GdtSelectors {
    *SELECTORS.wait()
}

/// Initializes the GDT, TSS and segment registers.
pub fn init() {
    // 1. Allocate a TSS and give it a dedicated stack for double faults.
    //    `Box::leak` gives us a `&'static mut` reference whose address never
    //    changes; the TSS descriptor stores this address.
    let tss: &'static mut TaskStateSegment = Box::leak(Box::new(TaskStateSegment::new()));
    let stack: &'static mut [u8] =
        Box::leak(vec![0u8; DOUBLE_FAULT_STACK_SIZE].into_boxed_slice());
    let stack_top = stack.as_ptr() as u64 + stack.len() as u64;
    tss.interrupt_stack_table[DOUBLE_FAULT_IST_INDEX as usize] = VirtAddr::new(stack_top);

    // 2. Build the GDT. Entries are appended in order; the returned selectors
    //    are their indices into the table.
    let mut gdt = GlobalDescriptorTable::new();
    let code_selector = gdt.append(Descriptor::kernel_code_segment());
    let data_selector = gdt.append(Descriptor::kernel_data_segment());
    let tss_selector = gdt.append(Descriptor::tss_segment(tss));

    SELECTORS.call_once(|| GdtSelectors {
        code: code_selector,
        data: data_selector,
        tss: tss_selector,
    });

    // 3. Load the GDT into the `GDTR` register.
    GDT.call_once(|| gdt);
    GDT.wait().load();

    // 4. Reload the segment registers. `CS` must be reloaded through a far
    //    jump/return; the other data segments are loaded directly.
    unsafe {
        CS::set_reg(code_selector);
        DS::set_reg(data_selector);
        SS::set_reg(data_selector);
        ES::set_reg(data_selector);
        // Load the TSS so the CPU knows about the IST entries.
        load_tss(tss_selector);
    }
}
