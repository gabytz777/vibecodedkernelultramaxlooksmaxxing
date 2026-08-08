//! # kernel.rs
//!
//! The kernel's initialization sequence (`kernel_main`).
//!
//! The order matters:
//!
//! 1. **Serial console** – works before anything else, so boot failures are
//!    visible even without a screen.
//! 2. **Boot info** – extract the memory map and physical-memory offset.
//! 3. **Memory management** – physical frame manager, then paging (which maps
//!    the kernel heap), then the heap allocator. Everything that allocates
//!    (terminal, GDT, filesystem, processes) must come *after* this.
//! 4. **CPU setup** – GDT/TSS and interrupt handling.
//! 5. **Devices** – PIT timer and PS/2 keyboard.
//! 6. **Services** – filesystem, RAM disk, scheduler, shell state.
//! 7. **Enable interrupts** and hand control to the shell.

use bootloader_api::BootInfo;

/// The kernel entry point (called from `main.rs`).
pub fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    // 1. Serial console.
    crate::serial::init();
    crate::serial_println!("==============================");
    crate::serial_println!("VIBECODED KERNEL: booting...");
    crate::serial_println!("==============================");

    // 2. Extract boot information.
    unsafe {
        crate::boot::init(&mut *boot_info);
    }
    crate::serial_println!("boot: physical-memory offset = {:#x}", crate::boot::physical_memory_offset());

    // 3. Memory management (the heap must exist before anything allocates).
    crate::memory::init(crate::boot::memory_regions());
    crate::paging::init(crate::boot::physical_memory_offset());
    crate::serial_println!("paging: kernel heap mapped at {:#x} ({})", crate::paging::HEAP_START, crate::paging::HEAP_SIZE);

    crate::allocator::init();
    crate::serial_println!("allocator: heap ready ({} KiB)", crate::allocator::total_bytes() / 1024);

    // The memory map summary allocates a String, so print it only now that the
    // heap allocator is initialized.
    crate::serial_println!("boot: memory map:");
    crate::serial_print!("{}", crate::boot::memory_map_summary());
    crate::serial_println!("memory: {} KiB usable", crate::memory::total_usable_bytes() / 1024);

    // 4. CPU setup.
    crate::gdt::init();
    crate::serial_println!("gdt: loaded (code/data/tss selectors)");
    crate::interrupts::init();
    crate::serial_println!("idt: loaded, PIC remapped (timer=0x20, keyboard=0x21)");

    // The terminal needs the heap; initialize it now.
    let has_fb = crate::terminal::init(boot_info);
    crate::serial_println!("terminal: online ({})", if has_fb { "framebuffer" } else { "vga-text" });

    // 5. Devices.
    crate::timer::init();
    crate::serial_println!("timer: PIT at {} Hz", crate::timer::TICKS_PER_SECOND);
    crate::keyboard::init();
    crate::serial_println!("keyboard: PS/2 ready");
    let _ = crate::ac97::init(); // logs its own outcome
    if crate::mouse::init() {
        crate::serial_println!("mouse: PS/2 ready");
    } else {
        crate::serial_println!("mouse: none detected (GUI will be keyboard-only)");
    }

    // 6. Services.
    crate::filesystem::init();
    crate::serial_println!("filesystem: ramfs mounted at /");
    crate::ramdisk::init();
    crate::serial_println!("ramdisk: ramdisk0 online ({} KiB)", crate::ramdisk::DISK_SIZE / 1024);
    crate::scheduler::init();
    crate::shell::init();
    crate::shell::install_completion();

    // 7. Enable interrupts and welcome the user.
    x86_64::instructions::interrupts::enable();
    crate::serial_println!("interrupts: enabled");
    crate::serial_println!("kernel: boot sequence complete");

    print_banner(has_fb);

    if let Ok(motd) = crate::filesystem::read_string("/etc/motd") {
        crate::kprint!("{}", motd);
    }

    // Boot straight into the desktop GUI; pressing Escape returns to the shell.
    crate::gui::start();

    crate::shell::run();
}

/// Prints the boot banner to the terminal.
fn print_banner(has_fb: bool) {
    crate::terminal::set_color(14, 0); // yellow
    crate::kprintln!("================================================");
    crate::kprintln!("   V I B E C O D E D   K E R N E L");
    crate::terminal::set_color(9, 0); // light blue
    crate::kprintln!("      ultra max looksmaxxing edition");
    crate::terminal::set_color(7, 0);
    crate::kprintln!("================================================");
    crate::kprintln!("mode      : {}", if has_fb { "framebuffer" } else { "VGA text mode" });
    crate::kprintln!("screen    : {}x{} characters", crate::terminal::cols(), crate::terminal::rows());
    let (family, model, stepping) = crate::utils::cpu_model_info();
    crate::kprintln!("cpu       : family {family}, model {model}, stepping {stepping}");
    crate::kprintln!("vendor    : {}", crate::utils::cpu_vendor_string());
    crate::kprintln!("memory    : {} KiB usable", crate::memory::total_usable_bytes() / 1024);
    crate::kprintln!("heap      : {} KiB", crate::allocator::total_bytes() / 1024);
    crate::kprintln!("uptime    : {}", crate::timer::uptime_string());
    crate::terminal::reset_colors();
    crate::kprintln!("");
}
