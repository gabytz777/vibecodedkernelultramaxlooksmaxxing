//! # paging.rs
//!
//! Paging setup: identity-maps a few low physical addresses that the kernel
//! still needs (the VGA text buffer) and maps the kernel heap into virtual
//! address space.
//!
//! The bootloader already set up page tables that map the kernel itself and
//! provide an *offset* mapping of all of physical memory at
//! `physical_memory_offset`. We build an [`OffsetPageTable`] on top of that
//! mapping so that we can allocate new pages.
//!
//! ## Virtual address layout used by the kernel
//!
//! - `0x0000_0000_0000_0000` – `0x0000_0000_7FFF_FFFF` user-ish / low memory
//! - `0x0000_0000_B8000`     – VGA text buffer (identity mapped)
//! - `0x0000_0001_0000_0000` – kernel heap (48 MiB)
//! - `0x0000_0001_4000_0000` – device registers (see [`map_mmio`])

use core::sync::atomic::{AtomicU64, Ordering};

use spin::Once;
use x86_64::structures::paging::{
    mapper::MapperFlush, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame,
    Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

use crate::memory;

/// The virtual address where the kernel heap begins.
pub const HEAP_START: u64 = 0x0000_0001_0000_0000;
/// The size of the kernel heap.
///
/// The desktop keeps two full-screen RGB buffers, which take 12 MiB at
/// 1920x1080 and 22 MiB at 2560x1440.
pub const HEAP_SIZE: u64 = 48 * 1024 * 1024;

/// Where [`map_mmio`] places device registers.
const MMIO_START: u64 = 0x0000_0001_4000_0000;
/// The next free address in that area.
static MMIO_NEXT: AtomicU64 = AtomicU64::new(MMIO_START);

/// The physical-memory offset mapping chosen by the bootloader.
static PHYS_OFFSET: Once<u64> = Once::new();

/// Initializes paging. Must be called after `memory::init`.
pub fn init(physical_memory_offset: u64) {
    PHYS_OFFSET.call_once(|| physical_memory_offset);

    let mut mapper = offset_page_table();

    // Identity-map the VGA text buffer so the vga module can keep using
    // address 0xB8000 without going through the offset mapping.
    let vga_frame: PhysFrame<Size4KiB> = PhysFrame::containing_address(PhysAddr::new(0xB8000));
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
    unsafe {
        mapper
            .identity_map(vga_frame, flags, &mut memory::BootInfoFrameAllocator)
            .expect("could not identity-map VGA buffer")
            .flush();
    }

    // Map the kernel heap: one physical frame per virtual page.
    let heap_start = VirtAddr::new(HEAP_START);
    let heap_end = VirtAddr::new(HEAP_START + HEAP_SIZE);
    let pages = Page::range_inclusive(
        Page::containing_address(heap_start),
        Page::containing_address(heap_end - 1u64),
    );
    for page in pages {
        let frame = memory::alloc_frame().expect("out of memory while mapping the heap");
        unsafe {
            mapper
                .map_to(
                    page,
                    frame,
                    flags,
                    &mut memory::BootInfoFrameAllocator,
                )
                .expect("could not map heap page")
                .flush();
        }
    }
}

/// Returns the physical-memory offset chosen by the bootloader.
pub fn physical_memory_offset() -> u64 {
    *PHYS_OFFSET.get().expect("paging not initialized")
}

/// Builds an [`OffsetPageTable`] mapper that operates on the currently active
/// level-4 page table.
fn offset_page_table() -> OffsetPageTable<'static> {
    use x86_64::registers::control::Cr3;

    let phys_offset = VirtAddr::new(physical_memory_offset());
    let (level_4_frame, _) = Cr3::read();
    let level_4_addr = phys_offset + level_4_frame.start_address().as_u64();
    let level_4_ptr = level_4_addr.as_mut_ptr::<PageTable>();

    // SAFETY: the offset mapping is guaranteed by the bootloader config to map
    // all of physical memory, and the level-4 page table is alive for the
    // whole kernel lifetime.
    let level_4_table = unsafe { &mut *level_4_ptr };
    // SAFETY: the lifetime of the level-4 table is 'static (it lives forever).
    unsafe { OffsetPageTable::new(level_4_table, phys_offset) }
}

/// Maps a single virtual page to a freshly allocated physical frame.
pub fn map_page(
    mapper: &mut OffsetPageTable<'static>,
    page: Page<Size4KiB>,
    flags: PageTableFlags,
) -> Result<MapperFlush<Size4KiB>, x86_64::structures::paging::mapper::MapToError<Size4KiB>> {
    let frame = memory::alloc_frame().expect("out of physical memory");
    // SAFETY: caller guarantees the mapping is not already in use and the
    // frame is not otherwise aliased.
    unsafe { mapper.map_to(page, frame, flags, &mut memory::BootInfoFrameAllocator) }
}

/// Maps device registers, uncached, and returns their virtual address. Works
/// for any physical address, including ones above the bootloader's mapping of
/// RAM. `phys` must be page-aligned. The mapping is never removed.
pub fn map_mmio(phys: u64, size: u64) -> Option<u64> {
    let pages = size.div_ceil(4096);
    let virt = MMIO_NEXT.fetch_add(pages * 4096, Ordering::Relaxed);
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_CACHE
        | PageTableFlags::WRITE_THROUGH;
    let mut mapper = offset_page_table();
    for i in 0..pages {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt + i * 4096));
        let frame = PhysFrame::containing_address(PhysAddr::try_new(phys + i * 4096).ok()?);
        // SAFETY: the virtual range is fresh and the frame is device memory,
        // which the frame allocator never hands out.
        unsafe { mapper.map_to(page, frame, flags, &mut memory::BootInfoFrameAllocator) }
            .ok()?
            .flush();
    }
    Some(virt)
}

/// Returns a small helper that creates a new mapper each time it is used.
/// This is used by the frame allocator to obtain a mapper for kernel use.
pub fn active_mapper() -> OffsetPageTable<'static> {
    offset_page_table()
}
