//! # ramdisk.rs
//!
//! An emulated RAM disk: a block device whose storage is a chunk of kernel
//! heap. It looks like a tiny block disk to the rest of the kernel (`lsblk`)
//! and can be formatted / inspected from the shell.
//!
//! ## Layout
//!
//! The disk is a raw array of `BLOCK_SIZE` byte blocks. Block 0 holds a simple
//! *superblock*:
//!
//! ```text
//! offset 0  : magic "VBRD"
//! offset 4  : version (u32)
//! offset 8  : label (16 bytes)
//! offset 24 : total blocks (u32)
//! offset 28 : used blocks (u32)
//! ```

use spin::Mutex;

use crate::alloc::boxed::Box;
use crate::alloc::string::{String, ToString};
use crate::alloc::vec;

/// Size of a single disk block in bytes.
pub const BLOCK_SIZE: usize = 512;
/// Number of blocks on the RAM disk.
pub const BLOCK_COUNT: usize = 1024;
/// Total size of the RAM disk in bytes.
pub const DISK_SIZE: usize = BLOCK_SIZE * BLOCK_COUNT;

/// Magic bytes written in the superblock of a formatted disk.
const SUPERBLOCK_MAGIC: &[u8; 4] = b"VBRD";
/// Version of the on-disk format.
const SUPERBLOCK_VERSION: u32 = 1;
/// Default label for a freshly formatted disk.
const DEFAULT_LABEL: &str = "RAMDISK";

/// The RAM disk storage.
static RAM_DISK: Mutex<Option<Box<[u8]>>> = Mutex::new(None);

/// Initializes the RAM disk and formats it.
pub fn init() {
    let data = vec![0u8; DISK_SIZE].into_boxed_slice();
    *RAM_DISK.lock() = Some(data);
    format(DEFAULT_LABEL);
}

/// Returns the disk label read from the superblock.
pub fn label() -> alloc::string::String {
    with_superblock(|sb| {
        alloc::string::String::from_utf8_lossy(&sb[8..24])
            .trim_end_matches('\0')
            .to_string()
    })
}

/// Returns the number of used blocks.
pub fn used_blocks() -> u32 {
    with_superblock(|sb| {
        u32::from_le_bytes([sb[28], sb[29], sb[30], sb[31]])
    })
}

/// Returns the total number of blocks.
pub fn total_blocks() -> u32 {
    BLOCK_COUNT as u32
}

/// Returns `true` if the disk looks formatted (magic matches).
pub fn is_formatted() -> bool {
    let data = RAM_DISK.lock();
    match data.as_ref() {
        Some(d) => &d[0..4] == SUPERBLOCK_MAGIC,
        None => false,
    }
}

/// Reads one block into `buf`. Returns `false` on an out-of-bounds request.
pub fn read_block(index: usize, buf: &mut [u8]) -> bool {
    let data = RAM_DISK.lock();
    let Some(d) = data.as_ref() else {
        return false;
    };
    let start = index * BLOCK_SIZE;
    if start + BLOCK_SIZE > d.len() || buf.len() < BLOCK_SIZE {
        return false;
    }
    buf.copy_from_slice(&d[start..start + BLOCK_SIZE]);
    true
}

/// Writes one block from `buf`. Returns `false` on an out-of-bounds request.
pub fn write_block(index: usize, buf: &[u8]) -> bool {
    let mut data = RAM_DISK.lock();
    let Some(d) = data.as_mut() else {
        return false;
    };
    let start = index * BLOCK_SIZE;
    if start + BLOCK_SIZE > d.len() || buf.len() < BLOCK_SIZE {
        return false;
    }
    d[start..start + BLOCK_SIZE].copy_from_slice(buf);
    true
}

/// Zeroes the whole disk and writes a fresh superblock.
pub fn format(label: &str) {
    let mut data = RAM_DISK.lock();
    let Some(d) = data.as_mut() else {
        return;
    };
    for b in d.iter_mut() {
        *b = 0;
    }
    // Superblock.
    d[0..4].copy_from_slice(SUPERBLOCK_MAGIC);
    d[4..8].copy_from_slice(&SUPERBLOCK_VERSION.to_le_bytes());
    let label_bytes = label.as_bytes();
    let n = label_bytes.len().min(16);
    d[8..8 + n].copy_from_slice(&label_bytes[..n]);
    d[24..28].copy_from_slice(&(BLOCK_COUNT as u32).to_le_bytes());
    d[28..32].copy_from_slice(&0u32.to_le_bytes());
}

/// Helper: runs a closure over the superblock bytes.
fn with_superblock<T>(f: impl FnOnce(&[u8]) -> T) -> T {
    let data = RAM_DISK.lock();
    f(&data.as_ref().expect("ramdisk not initialized")[0..32])
}

/// Used for `lsblk` output.
pub fn info() -> alloc::string::String {
    alloc::format!(
        "ramdisk0   {} KiB  {}/{} blocks  formatted: {}",
        DISK_SIZE / 1024,
        used_blocks(),
        total_blocks(),
        if is_formatted() { "yes" } else { "no" },
    )
}
