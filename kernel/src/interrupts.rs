//! # interrupts.rs
//!
//! Sets up the *Interrupt Descriptor Table* (IDT) and the *Programmable
//! Interrupt Controller* (8259 PIC).
//!
//! ## How interrupts work on x86-64
//!
//! Every interrupt or exception has a number between 0 and 255. When one
//! arrives, the CPU looks up the corresponding *gate descriptor* in the IDT
//! and calls the handler that is stored there. Handlers for CPU exceptions
//! (0x00 - 0x1F) are set up below; the two hardware IRQs we care about (the
//! PIT timer and the PS/2 keyboard) are *remapped* to vectors 0x20 and 0x21 so
//! that they do not collide with the CPU exceptions.
//!
//! The [`pic8259`] crate reconfigures the two 8259 PIC chips. Because both
//! chips are cascaded, the kernel must acknowledge every handled interrupt
//! with an *End Of Interrupt* (EOI) command.

use pic8259::ChainedPics;
use spin::{Mutex, Once};
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

use crate::gdt;
use crate::keyboard;
use crate::mouse;
use crate::scheduler;
use crate::timer;

/// The vector number that the master PIC starts at (was 0x08 by default,
/// which collides with CPU exceptions, so we remap it to 0x20).
const PIC_1_OFFSET: u8 = 0x20;
/// The vector number that the slave PIC starts at.
const PIC_2_OFFSET: u8 = 0x28;

/// The 8259 PIC chips. `ChainedPics::new` is an `unsafe` function, so the
/// instance is created at runtime inside `init` (the `Option` starts as `None`).
pub static PICS: Mutex<Option<ChainedPics>> = Mutex::new(None);

/// The IDT. Stored in a `Once` because `load` needs a `&'static` reference.
static IDT: Once<InterruptDescriptorTable> = Once::new();

/// Tracks which IDT vectors were set up (for the `idtinfo` command).
static SET_VECTORS: Mutex<[bool; 256]> = Mutex::new([false; 256]);

/// Returns a human-readable summary of the configured IDT vectors.
pub fn idt_summary() -> alloc::string::String {
    let vectors = SET_VECTORS.lock();
    let mut out = alloc::string::String::new();
    out.push_str("Configured IDT vectors:\n");
    for (vec, &set) in vectors.iter().enumerate() {
        if set {
            out.push_str(&alloc::format!("  {vec:>3} (0x{vec:02x}): {}\n", vector_name(vec as u8)));
        }
    }
    out.push_str("All other vectors are masked/unused.\n");
    out
}

fn vector_name(vec: u8) -> alloc::string::String {
    match vec {
        0 => "divide error".into(),
        1 => "debug".into(),
        2 => "non-maskable interrupt".into(),
        3 => "breakpoint".into(),
        4 => "overflow".into(),
        5 => "bound range exceeded".into(),
        6 => "invalid opcode".into(),
        7 => "device not available".into(),
        8 => "double fault".into(),
        10 => "invalid tss".into(),
        11 => "segment not present".into(),
        12 => "stack segment fault".into(),
        13 => "general protection fault".into(),
        14 => "page fault".into(),
        17 => "alignment check".into(),
        18 => "machine check".into(),
        19 => "simd floating point".into(),
        20 => "virtualization".into(),
        21 => "control protection".into(),
        28 => "hv injection".into(),
        29 => "vmm communication".into(),
        30 => "security".into(),
         0x20 => "timer (PIT)".into(),
         0x21 => "keyboard (PS/2)".into(),
         0x2C => "mouse (PS/2)".into(),
         v => alloc::format!("vector {v}"),
    }
}

/// Interrupt vector numbers for the hardware devices we use.
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum InterruptIndex {
    /// The PIT timer (interval timer interrupt).
    Timer = PIC_1_OFFSET,
    /// The PS/2 keyboard.
    Keyboard = PIC_1_OFFSET + 1,
    /// The PS/2 mouse (cascaded through the slave PIC).
    Mouse = PIC_2_OFFSET + 4,
}

impl InterruptIndex {
    /// Returns the raw vector number.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Initializes the IDT and the PIC, and enables the two device IRQs.
pub fn init() {
    let mut idt = InterruptDescriptorTable::new();

    // --- CPU exceptions without an error code -----------------------------
    idt.divide_error.set_handler_fn(divide_error_handler);
    idt.debug.set_handler_fn(debug_handler);
    idt.non_maskable_interrupt.set_handler_fn(non_maskable_interrupt_handler);
    idt.breakpoint.set_handler_fn(breakpoint_handler);
    idt.overflow.set_handler_fn(overflow_handler);
    idt.bound_range_exceeded.set_handler_fn(bound_range_exceeded_handler);
    idt.invalid_opcode.set_handler_fn(invalid_opcode_handler);
    idt.device_not_available.set_handler_fn(device_not_available_handler);
    idt.simd_floating_point.set_handler_fn(simd_floating_point_handler);
    idt.virtualization.set_handler_fn(virtualization_handler);
    idt.hv_injection_exception.set_handler_fn(hv_injection_exception_handler);

    // --- CPU exceptions with an error code --------------------------------
    idt.invalid_tss.set_handler_fn(invalid_tss_handler);
    idt.segment_not_present.set_handler_fn(segment_not_present_handler);
    idt.stack_segment_fault.set_handler_fn(stack_segment_fault_handler);
    idt.general_protection_fault.set_handler_fn(general_protection_fault_handler);
    idt.alignment_check.set_handler_fn(alignment_check_handler);
    idt.cp_protection_exception.set_handler_fn(cp_protection_exception_handler);
    idt.vmm_communication_exception.set_handler_fn(vmm_communication_exception_handler);
    idt.security_exception.set_handler_fn(security_exception_handler);

    // --- Page fault (returns a useful error code) -------------------------
    idt.page_fault.set_handler_fn(page_fault_handler);

    // --- Fatal exceptions: the handler never returns ----------------------
    // The double fault handler runs on a dedicated stack (IST index 0) so
    // that a corrupted stack pointer does not immediately triple-fault.
    unsafe {
        idt.double_fault
            .set_handler_fn(double_fault_handler)
            .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
    }
    idt.machine_check.set_handler_fn(machine_check_handler);

    // --- Hardware IRQs ----------------------------------------------------
    idt[InterruptIndex::Timer.as_u8()].set_handler_fn(timer_interrupt_handler);
    idt[InterruptIndex::Keyboard.as_u8()].set_handler_fn(keyboard_interrupt_handler);
    idt[InterruptIndex::Mouse.as_u8()].set_handler_fn(mouse_interrupt_handler);

    // Record which vectors were configured (for `idtinfo`).
    {
        const CONFIGURED: &[u8] = &[
            0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 17, 18, 19, 20, 21, 28, 29, 30,
            InterruptIndex::Timer.as_u8(),
            InterruptIndex::Keyboard.as_u8(),
            InterruptIndex::Mouse.as_u8(),
        ];
        let mut vectors = SET_VECTORS.lock();
        for &vec in CONFIGURED {
            vectors[vec as usize] = true;
        }
    }

    // Store and load the IDT.
    IDT.call_once(|| idt);
    IDT.wait().load();

    // Reconfigure the PIC chips (ICW1-ICW4). After this call every IRQ is
    // masked off.
    *PICS.lock() = Some(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });
    unsafe {
        PICS.lock().as_mut().unwrap().initialize();
    }
    // Unmask the IRQs we need. In the mask byte, a set bit disables an IRQ:
    // enable IRQ0 (timer), IRQ1 (keyboard) and IRQ2 (the cascade line to the
    // slave PIC) on the master; on the slave, enable IRQ4 (which is IRQ12,
    // the PS/2 mouse) and leave everything else masked.
    unsafe {
        PICS.lock().as_mut().unwrap().write_masks(0xF8, 0xEF);
    }
}

// ---------------------------------------------------------------------------
// Exception handlers
// ---------------------------------------------------------------------------

/// A tiny helper used by the exception handlers: formats the interrupt stack
/// frame (the registers saved by the CPU) into a string.
fn frame_info(frame: &InterruptStackFrame) -> alloc::string::String {
    alloc::format!("{frame:#?}")
}

extern "x86-interrupt" fn divide_error_handler(frame: InterruptStackFrame) {
    panic!("DIVISION BY ZERO (vector 0)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn debug_handler(frame: InterruptStackFrame) {
    panic!("DEBUG EXCEPTION (vector 1)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn non_maskable_interrupt_handler(frame: InterruptStackFrame) {
    panic!("NON-MASKABLE INTERRUPT (vector 2)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn breakpoint_handler(frame: InterruptStackFrame) {
    panic!("BREAKPOINT (vector 3)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn overflow_handler(frame: InterruptStackFrame) {
    panic!("OVERFLOW (vector 4)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn bound_range_exceeded_handler(frame: InterruptStackFrame) {
    panic!("BOUND RANGE EXCEEDED (vector 5)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn invalid_opcode_handler(frame: InterruptStackFrame) {
    panic!("INVALID OPCODE (vector 6)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn device_not_available_handler(frame: InterruptStackFrame) {
    panic!("DEVICE NOT AVAILABLE (vector 7)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn invalid_tss_handler(frame: InterruptStackFrame, error_code: u64) {
    panic!(
        "INVALID TSS (vector 10), error code {error_code:#x}\n{}",
        frame_info(&frame)
    );
}

extern "x86-interrupt" fn segment_not_present_handler(frame: InterruptStackFrame, error_code: u64) {
    panic!(
        "SEGMENT NOT PRESENT (vector 11), error code {error_code:#x}\n{}",
        frame_info(&frame)
    );
}

extern "x86-interrupt" fn stack_segment_fault_handler(frame: InterruptStackFrame, error_code: u64) {
    panic!(
        "STACK SEGMENT FAULT (vector 12), error code {error_code:#x}\n{}",
        frame_info(&frame)
    );
}

extern "x86-interrupt" fn general_protection_fault_handler(
    frame: InterruptStackFrame,
    error_code: u64,
) {
    panic!(
        "GENERAL PROTECTION FAULT (vector 13), error code {error_code:#x}\n{}",
        frame_info(&frame)
    );
}

extern "x86-interrupt" fn page_fault_handler(frame: InterruptStackFrame, error_code: PageFaultErrorCode) {
    // CR2 holds the virtual address that caused the page fault.
    let address = x86_64::registers::control::Cr2::read_raw();
    panic!(
        "PAGE FAULT (vector 14) at {address:#x}\n{error_code:?}\n{}",
        frame_info(&frame)
    );
}

extern "x86-interrupt" fn alignment_check_handler(frame: InterruptStackFrame, error_code: u64) {
    panic!(
        "ALIGNMENT CHECK (vector 17), error code {error_code:#x}\n{}",
        frame_info(&frame)
    );
}

extern "x86-interrupt" fn simd_floating_point_handler(frame: InterruptStackFrame) {
    panic!("SIMD FLOATING POINT EXCEPTION (vector 19)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn virtualization_handler(frame: InterruptStackFrame) {
    panic!("VIRTUALIZATION EXCEPTION (vector 20)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn cp_protection_exception_handler(frame: InterruptStackFrame, error_code: u64) {
    panic!(
        "CONTROL PROTECTION EXCEPTION (vector 21), error code {error_code:#x}\n{}",
        frame_info(&frame)
    );
}

extern "x86-interrupt" fn hv_injection_exception_handler(frame: InterruptStackFrame) {
    panic!("HV INJECTION EXCEPTION (vector 28)\n{}", frame_info(&frame));
}

extern "x86-interrupt" fn vmm_communication_exception_handler(
    frame: InterruptStackFrame,
    error_code: u64,
) {
    panic!(
        "VMM COMMUNICATION EXCEPTION (vector 29), error code {error_code:#x}\n{}",
        frame_info(&frame)
    );
}

extern "x86-interrupt" fn security_exception_handler(frame: InterruptStackFrame, error_code: u64) {
    panic!(
        "SECURITY EXCEPTION (vector 30), error code {error_code:#x}\n{}",
        frame_info(&frame)
    );
}

/// Double fault: occurs when another exception is raised while handling an
/// exception. Runs on the dedicated IST stack. Never returns.
extern "x86-interrupt" fn double_fault_handler(frame: InterruptStackFrame, _error_code: u64) -> ! {
    panic!("DOUBLE FAULT (vector 8)\n{}", frame_info(&frame));
}

/// Machine check: fatal hardware error. Never returns.
extern "x86-interrupt" fn machine_check_handler(frame: InterruptStackFrame) -> ! {
    panic!("MACHINE CHECK (vector 18)\n{}", frame_info(&frame));
}

// ---------------------------------------------------------------------------
// Hardware interrupt handlers
// ---------------------------------------------------------------------------

/// Called on every timer tick (100 Hz by default).
extern "x86-interrupt" fn timer_interrupt_handler(_frame: InterruptStackFrame) {
    // Let the timer module update its tick counter and notify processes that
    // are waiting (sleeping).
    timer::tick();
    // Give the cooperative scheduler a chance to run other processes.
    scheduler::timer_tick();

    if let Some(pics) = PICS.lock().as_mut() {
        unsafe { pics.notify_end_of_interrupt(InterruptIndex::Timer.as_u8()) };
    }
}

/// Called whenever a PS/2 keyboard scancode is available.
extern "x86-interrupt" fn keyboard_interrupt_handler(_frame: InterruptStackFrame) {
    keyboard::interrupt();
    if let Some(pics) = PICS.lock().as_mut() {
        unsafe { pics.notify_end_of_interrupt(InterruptIndex::Keyboard.as_u8()) };
    }
}

/// Called whenever the PS/2 mouse has a byte to deliver.
extern "x86-interrupt" fn mouse_interrupt_handler(_frame: InterruptStackFrame) {
    mouse::interrupt();
    if let Some(pics) = PICS.lock().as_mut() {
        unsafe { pics.notify_end_of_interrupt(InterruptIndex::Mouse.as_u8()) };
    }
}
