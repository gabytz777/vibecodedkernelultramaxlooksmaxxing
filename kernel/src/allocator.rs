//! # allocator.rs
//!
//! The kernel heap and the global allocator.
//!
//! The pages backing the heap were mapped by `paging::init`; here we hand that
//! region to [`linked_list_allocator`], which implements a classic free-list
//! allocator. The [`alloc_error_handler`] panic handler converts an
//! out-of-memory allocation into a kernel panic message.

use linked_list_allocator::LockedHeap;
use x86_64::VirtAddr;

use crate::paging::{HEAP_SIZE, HEAP_START};

/// The global heap allocator.
#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

/// Initializes the heap allocator with the region mapped by `paging::init`.
///
/// Must be called after `paging::init`.
pub fn init() {
    // SAFETY: the heap pages were mapped by `paging::init` and are not used
    // anywhere else.
    unsafe {
        ALLOCATOR
            .lock()
            .init(VirtAddr::new(HEAP_START).as_mut_ptr(), HEAP_SIZE as usize);
    }
}

/// Returns the amount of heap memory in use, in bytes.
pub fn used_bytes() -> usize {
    ALLOCATOR.lock().used()
}

/// Returns the total heap size in bytes.
pub fn total_bytes() -> usize {
    HEAP_SIZE as usize
}

/// The alloc error handler required by `#![no_std]`: every failed allocation
/// panics with a clear message.
#[alloc_error_handler]
fn alloc_error_handler(layout: core::alloc::Layout) -> ! {
    panic!(
        "HEAP ALLOCATION ERROR: could not allocate {} bytes with alignment {}",
        layout.size(),
        layout.align()
    );
}
