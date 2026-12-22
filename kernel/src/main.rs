//! # vibecodedkernelultramaxlooksmaxxing
//!
//! An educational x86_64 operating system kernel written in Rust.
//!
//! This file is the *entry point* of the kernel. It declares the crate as a
//! freestanding binary (`no_std`, `no_main`) and hands control over to the
//! bootloader through the `entry_point!` macro.
//!
//! The actual initialization sequence lives in [`kernel::kernel_main`].

#![no_std]
#![no_main]
#![feature(abi_x86_interrupt)]
#![feature(alloc_error_handler)]

// The kernel heap needs the `alloc` crate (Vec, String, Box, ...).
extern crate alloc;

// Modules. The order does not matter for compilation, but it mirrors the boot
// sequence (low-level hardware first, higher-level services later).
mod allocator;
mod boot;
mod ac97;
mod ac97_pcm_meta;
mod commands;
mod filesystem;
mod framebuffer;
mod gdt;
mod gui;
mod interrupts;
mod keyboard;
mod kernel;
mod memory;
mod mouse;
mod pci;
mod pointer;
mod mt7902;
mod paging;
mod process;
mod ramdisk;
mod scheduler;
mod serial;
mod shell;
mod terminal;
mod timer;
mod utils;
mod vga;

use bootloader_api::{BootInfo, entry_point};

/// Kernel configuration passed to the bootloader.
///
/// We ask the bootloader to map the whole physical memory into the virtual
/// address space (`physical_memory = Some(Mapping::Dynamic)`). The kernel
/// needs this mapping to (a) read the page tables, (b) drive the physical
/// memory manager and (c) set up its heap through the `OffsetPageTable`
/// mapper. Everything else stays at the bootloader defaults.
const BOOTLOADER_CONFIG: bootloader_api::BootloaderConfig = {
    let mut config = bootloader_api::BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(bootloader_api::config::Mapping::Dynamic);
    config
};

/// Registers `kernel_main` as the kernel entry point. The macro generates a
/// `_start` symbol that the bootloader locates in the ELF file.
entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

/// The kernel entry point. This is the first Rust code that runs.
///
/// `boot_info` is a reference to a structure filled in by the bootloader that
/// describes the available memory, the framebuffer, the physical-memory
/// offset, and more. It lives in memory that the bootloader marked as
/// reserved, so it stays valid for the whole kernel lifetime.
fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    kernel::kernel_main(boot_info)
}

/// Panic handler.
///
/// When a panic occurs we do not unwind (the kernel is compiled with
/// `panic = "abort"`). Instead we dump the panic message to the serial port
/// and to the screen, then halt the CPU forever.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    serial::print_panic(info);
    terminal::panic_print(info);
    // Ensure that interrupts can no longer wake the CPU.
    x86_64::instructions::interrupts::disable();
    loop {
        x86_64::instructions::hlt();
    }
}
