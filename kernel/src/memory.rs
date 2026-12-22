//! # memory.rs
//!
//! A *physical memory manager*: hands out individual 4 KiB physical frames to
//! whoever needs them (page tables, the heap, process stacks, the framebuffer
//! driver, ...).
//!
//! The bootloader hands the kernel a list of *memory regions* describing the
//! physical address space; only regions marked [`MemoryRegionKind::Usable`] may
//! be allocated. This module keeps a "bump" pointer into those regions and a
//! small free list for frames that were released back to the kernel.
//!
//! ## Safety
//!
//! The region list is only valid for the lifetime of the kernel, and the
//! physical address it holds must be accessed through the offset mapping set up
//! by the bootloader (see [`crate::boot::phys_to_virt`]).

use alloc::vec::Vec;
use spin::{Mutex, Once};
use x86_64::structures::paging::{FrameAllocator, FrameDeallocator, PhysFrame, Size4KiB};
use x86_64::PhysAddr;

use bootloader_api::info::{MemoryRegion, MemoryRegionKind};

/// The physical memory regions reported by the bootloader.
static REGIONS: Once<&'static [MemoryRegion]> = Once::new();

/// The global frame manager state.
static MANAGER: Mutex<FrameManager> = Mutex::new(FrameManager::new());

/// Manages physical frames.
struct FrameManager {
    /// Current region we are bump-allocating from.
    region_index: usize,
    /// Next free physical address inside the current region.
    next_frame: u64,
    /// Frames that were deallocated and can be reused.
    free_list: Vec<u64>,
    /// Number of frames currently allocated (for statistics).
    allocated_frames: u64,
}

impl FrameManager {
    const fn new() -> Self {
        FrameManager {
            region_index: 0,
            next_frame: 0,
            free_list: Vec::new(),
            allocated_frames: 0,
        }
    }

    fn reset(&mut self, regions: &'static [MemoryRegion]) {
        self.region_index = 0;
        self.next_frame = 0;
        self.free_list.clear();
        self.allocated_frames = 0;
    }
}

/// Initializes the physical memory manager from the bootloader region list.
///
/// Must be called exactly once, before any allocation.
pub fn init(regions: &'static [MemoryRegion]) {
    REGIONS.call_once(|| regions);
    MANAGER.lock().reset(regions);
}

/// Rounds `value` up to the next multiple of `align`.
fn align_up(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}

/// Allocates a single 4 KiB physical frame, or `None` if the machine is out
/// of memory.
pub fn alloc_frame() -> Option<PhysFrame<Size4KiB>> {
    let mut manager = MANAGER.lock();

    // 1. Reuse a frame from the free list if any.
    if let Some(address) = manager.free_list.pop() {
        manager.allocated_frames += 1;
                return Some(unsafe { PhysFrame::from_start_address_unchecked(PhysAddr::new(address)) });
    }

    // 2. Bump through the usable regions.
    let regions = REGIONS.get().expect("memory manager not initialized");
    while manager.region_index < regions.len() {
        let region = regions[manager.region_index];
        if region.kind == MemoryRegionKind::Usable {
            let start = align_up(region.start, 4096);
            let end = region.end;

            if manager.next_frame < start {
                manager.next_frame = start;
            }
            if manager.next_frame + 4096 <= end {
                let address = manager.next_frame;
                manager.next_frame += 4096;
                manager.allocated_frames += 1;
        return Some(unsafe { PhysFrame::from_start_address_unchecked(PhysAddr::new(address)) });
            }
        }
        manager.region_index += 1;
        manager.next_frame = 0;
    }

    None
}

/// Allocates `count` physically contiguous frames below 4 GiB, for devices
/// that can only do 32-bit DMA. Returns the physical address of the first one.
pub fn alloc_contiguous(count: usize) -> Option<u64> {
    let bytes = count as u64 * 4096;
    let mut manager = MANAGER.lock();
    let regions = REGIONS.get().expect("memory manager not initialized");
    // Only the untouched part of memory is searched: from the bump pointer on.
    while let Some(region) = regions.get(manager.region_index) {
        if region.kind == MemoryRegionKind::Usable {
            let start = align_up(region.start, 4096).max(manager.next_frame);
            if start + bytes <= region.end {
                if start + bytes > 1 << 32 {
                    return None;
                }
                manager.next_frame = start + bytes;
                manager.allocated_frames += count as u64;
                return Some(start);
            }
            // Too small: keep what is left of it for single-frame requests.
            let mut frame = start;
            while frame + 4096 <= region.end {
                manager.free_list.push(frame);
                frame += 4096;
            }
        }
        manager.region_index += 1;
        manager.next_frame = 0;
    }
    None
}

/// Releases a frame back to the physical memory manager.
pub fn dealloc_frame(frame: PhysFrame<Size4KiB>) {
    let mut manager = MANAGER.lock();
    if manager.allocated_frames > 0 {
        manager.allocated_frames -= 1;
    }
    manager
        .free_list
        .push(frame.start_address().as_u64());
}

/// The total amount of usable physical memory in bytes.
pub fn total_usable_bytes() -> u64 {
    match REGIONS.get() {
        Some(regions) => regions
            .iter()
            .filter(|r| r.kind == MemoryRegionKind::Usable)
            .map(|r| r.end - r.start)
            .sum(),
        None => 0,
    }
}

/// The number of bytes currently allocated from physical memory.
pub fn used_bytes() -> u64 {
    MANAGER.lock().allocated_frames * 4096
}

/// The number of bytes that are still free.
pub fn free_bytes() -> u64 {
    total_usable_bytes().saturating_sub(used_bytes())
}

/// A page allocator that is handed to the paging code. It simply delegates to
/// the global frame manager.
pub struct BootInfoFrameAllocator;

unsafe impl FrameAllocator<Size4KiB> for BootInfoFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        alloc_frame()
    }
}

impl FrameDeallocator<Size4KiB> for BootInfoFrameAllocator {
    unsafe fn deallocate_frame(&mut self, frame: PhysFrame<Size4KiB>) {
        dealloc_frame(frame);
    }
}

/// Convenience wrapper used by the heap and the paging code.
pub struct GlobalFrameAllocator;

unsafe impl FrameAllocator<Size4KiB> for GlobalFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        alloc_frame()
    }
}
