//! # boot.rs
//!
//! Extracts the information that the bootloader handed to us (via the
//! [`BootInfo`] struct) and makes it available to the rest of the kernel.
//!
//! The bootloader gives us several things:
//!
//! - **`memory_regions`**: the physical memory map reported by the
//!   BIOS/UEFI firmware. Only regions with kind `Usable` may be allocated.
//! - **`physical_memory_offset`**: the virtual address at which the bootloader
//!   mapped *all* physical memory. Adding this offset to a physical address
//!   yields the virtual address at which that physical page can be read and
//!   written. The kernel uses this to reach the page tables and arbitrary
//!   physical frames.
//! - **`framebuffer`**: a pointer to a pixel framebuffer that the bootloader
//!   set up (via VESA/VBE on BIOS, or GOP on UEFI). The terminal renders into
//!   it.
//! - **`rsdp_addr`**: address of the ACPI RSDP table (we do not use ACPI yet,
//!   but it is stored for future expansion).

use alloc::string::ToString;
use bootloader_api::info::{MemoryRegion, MemoryRegionKind, Optional};

/// The virtual address at which the bootloader mapped all physical memory.
/// `None` means the mapping is unavailable (should not happen with our
/// configuration, but we degrade gracefully).
static PHYSICAL_MEMORY_OFFSET: spin::Once<u64> = spin::Once::new();

/// The physical memory map handed over by the bootloader.
static MEMORY_REGIONS: spin::Once<&'static [MemoryRegion]> = spin::Once::new();

/// The address of the ACPI RSDP structure, if one was found.
static RSDP_ADDR: spin::Once<Option<u64>> = spin::Once::new();

/// Extracts the boot information and stores it in the static fields above.
///
/// ## Safety
///
/// The bootloader guarantees that `boot_info` and all slices reachable from it
/// remain valid for the whole lifetime of the kernel, so storing copies of them
/// in statics is sound.
pub unsafe fn init(boot_info: &mut bootloader_api::BootInfo) {
    let physical_memory_offset = match boot_info.physical_memory_offset {
        Optional::Some(offset) => offset,
        Optional::None => 0,
    };
    PHYSICAL_MEMORY_OFFSET.call_once(|| physical_memory_offset);

    // Copy the region descriptor (pointer + length) out of the BootInfo. The
    // bootloader guarantees the backing memory is valid for the whole kernel
    // lifetime, so the resulting `&'static mut` slice is sound.
    let regions: &'static mut [MemoryRegion] =
        unsafe { core::ptr::read(&boot_info.memory_regions) }.into();
    let regions: &'static [MemoryRegion] = regions;
    MEMORY_REGIONS.call_once(|| regions);

    let rsdp = match boot_info.rsdp_addr {
        Optional::Some(addr) => Some(addr),
        Optional::None => None,
    };
    RSDP_ADDR.call_once(|| rsdp);
}

/// Returns the virtual address at which physical memory is mapped.
pub fn physical_memory_offset() -> u64 {
    PHYSICAL_MEMORY_OFFSET.get().copied().unwrap_or(0)
}

/// Returns the physical memory map.
pub fn memory_regions() -> &'static [MemoryRegion] {
    MEMORY_REGIONS.get().copied().unwrap_or(&[])
}

/// Returns the ACPI RSDP address if it was reported by the firmware.
pub fn rsdp_addr() -> Option<u64> {
    RSDP_ADDR.get().copied().flatten()
}

/// Convenience: converts a physical address into a virtual address that the
/// kernel can dereference, using the bootloader's physical memory mapping.
pub fn phys_to_virt(phys: u64) -> u64 {
    physical_memory_offset().wrapping_add(phys)
}

/// Counts how many usable (allocatable) bytes the machine has.
pub fn total_usable_memory() -> u64 {
    memory_regions()
        .iter()
        .filter(|r| r.kind == MemoryRegionKind::Usable)
        .map(|r| r.end - r.start)
        .sum()
}

/// Returns a short, human-readable description of every memory region.
pub fn memory_map_summary() -> alloc::string::String {
    use alloc::format;
    let mut s = alloc::string::String::new();
    for r in memory_regions() {
        let kind = match r.kind {
            MemoryRegionKind::Usable => "usable".to_string(),
            MemoryRegionKind::Bootloader => "bootloader".to_string(),
            MemoryRegionKind::UnknownUefi(tag) => format!("unknown-uefi({tag})"),
            MemoryRegionKind::UnknownBios(tag) => format!("unknown-bios({tag})"),
            _ => "other".to_string(),
        };
        s.push_str(&format!(
            "  0x{:016x} - 0x{:016x} ({:6} KiB)  {}\n",
            r.start,
            r.end,
            (r.end - r.start) / 1024,
            kind
        ));
    }
    s
}
