//! # ac97.rs
//!
//! A minimal Intel 82801AA AC'97 audio driver, matching QEMU's `-device AC97`
//! emulation. The driver plays one embedded PCM clip (the "faaah" sound)
//! through the controller's native audio bus master (NABM) DMA.
//!
//! This driver is also released standalone as the `vibecoded-ac97` crate
//! (github.com/gabytz777/vibecoded-ac97) under the vibecoded-ac97
//! Attribution License, which requires crediting that repository.
//!
//! DMA buffers must live at *known physical addresses*. The kernel image is
//! not identity-mapped (its ELF segments have page-alignment gaps between
//! virtual and file offsets), so the driver allocates raw physical frames
//! (via [`crate::memory`]) and accesses them through the bootloader's direct
//! map (`phys + physical_memory_offset`).

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use x86_64::instructions::port::Port;

use crate::boot;

/// NAM (native audio mixer) IO base.
static NAM: AtomicUsize = AtomicUsize::new(0);
/// NABM (native audio bus master) IO base.
static NABM: AtomicUsize = AtomicUsize::new(0);

/// Intel 82801AA AC'97 (QEMU "AC97").
const VENDOR_INTEL: u16 = 0x8086;
const DEVICE_82801AA_AC97: u16 = 0x2415;

// NABM PCM-out register offsets (82801AA: 16-byte block per bus master,
// CR at +0x0b, LVI at +0x05).
const PO_BDBAR: u16 = 0x10; // buffer descriptor list base (32-bit)
const PO_LVI: u16 = 0x15; // last valid index (8-bit)
const PO_SR: u16 = 0x16; // status (16-bit)
const PO_PICB: u16 = 0x18; // current byte count (16-bit)
const PO_CR: u16 = 0x1b; // control (8-bit)

const SR_DCH: u16 = 1; // DMA controller halted
const CR_RR: u8 = 2; // reset bus master
const CR_RPBM: u8 = 1; // run

/// Max number of BDL descriptors (hardware limit is 32).
const MAX_DESC: usize = 32;

/// The embedded "faaah" PCM clip (48000 Hz stereo s16le).
#[repr(C, align(4))]
struct PcmData([u8; crate::ac97_pcm_meta::FAAAH_LEN]);
static FAAAH_PCM: PcmData = PcmData(*include_bytes!("ac97_pcm.raw"));

/// Whether the DMA buffers are ready.
static DMA_READY: AtomicBool = AtomicBool::new(false);
/// Physical address of the buffer descriptor list (one 4 KiB frame).
static BDL_PHYS: AtomicUsize = AtomicUsize::new(0);
/// Number of valid entries in `CHUNKS`.
static CHUNK_COUNT: AtomicUsize = AtomicUsize::new(0);
/// (physical address, byte length) of each contiguous PCM chunk.
static mut CHUNKS: [[usize; 2]; MAX_DESC] = [[0, 0]; MAX_DESC];

/// Reads a 32-bit PCI configuration register.
fn pci_read(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((offset as u32) & 0xFC);
    unsafe {
        Port::new(0xCF8).write(addr);
        Port::new(0xCFC).read()
    }
}

/// Writes a 32-bit PCI configuration register.
fn pci_write(bus: u8, dev: u8, func: u8, offset: u8, value: u32) {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((offset as u32) & 0xFC);
    unsafe {
        Port::new(0xCF8).write(addr);
        Port::new(0xCFC).write(value);
    }
}

/// Finds the AC'97 controller, enables it, unmutes the codec and prepares the
/// DMA buffers. Returns `true` if a sound card is available.
pub fn init() -> bool {
    for dev in 0..32u8 {
        let id = pci_read(0, dev, 0, 0);
        let vendor = id as u16;
        let device = (id >> 16) as u16;
        if vendor == 0xFFFF {
            continue;
        }
        if vendor == VENDOR_INTEL && device == DEVICE_82801AA_AC97 {
            // Enable I/O space (bit 0) and bus mastering (bit 2).
            let cmd = pci_read(0, dev, 0, 0x04);
            pci_write(0, dev, 0, 0x04, cmd | 0x5);
            // BAR0 = NAM, BAR1 = NABM (both I/O ports).
            let nam = (pci_read(0, dev, 0, 0x10) & !0x3) as usize;
            let nabm = (pci_read(0, dev, 0, 0x14) & !0x3) as usize;
            if nam == 0 || nabm == 0 {
                return false;
            }
            NAM.store(nam, Ordering::Relaxed);
            NABM.store(nabm, Ordering::Relaxed);
            unsafe {
                // Reset the codec (returns it to its default state).
                Port::new(nam as u16).write(0x0000u16);
                // Unmute and set full volume: master (0x02) and PCM out (0x18).
                // The default after reset is muted (0x8000 / 0x8808).
                Port::new((nam + 0x02) as u16).write(0x0000u16);
                Port::new((nam + 0x18) as u16).write(0x0000u16);
            }
            crate::serial_println!(
                "ac97: Intel 82801AA found (nam={:#x} nabm={:#x})",
                nam,
                nabm
            );
            dma_init();
            return true;
        }
    }
    crate::serial_println!("ac97: no sound card found");
    false
}

/// Allocates the DMA buffers: one frame for the BDL plus contiguous frames
/// for the PCM clip, split into up to 32 chunks of at most 0x1FFFC bytes
/// (whole audio frames; the hardware length field is in 16-bit units).
fn dma_init() {
    let n = crate::ac97_pcm_meta::FAAAH_LEN;
    if n < 4 {
        return;
    }

    // 1. Buffer descriptor list: one 4 KiB frame, zeroed.
    let bdl_frame = match crate::memory::alloc_frame() {
        Some(frame) => frame,
        None => {
            crate::serial_println!("ac97: out of memory for BDL frame");
            return;
        }
    };
    let bdl_phys = bdl_frame.start_address().as_u64() as usize;
    let bdl_virt = boot::phys_to_virt(bdl_phys as u64) as usize as *mut u8;
    unsafe { core::ptr::write_bytes(bdl_virt, 0, 4096) }

    // 2. PCM chunks: each at most 0x1FFFC bytes (0xFFFF 16-bit units) and a
    //    multiple of 4 bytes so descriptors never split an audio frame.
    let mut chunks: [[usize; 2]; MAX_DESC] = [[0, 0]; MAX_DESC];
    let mut chunk_count = 0usize;
    let mut remaining = n;
    'chunks: while remaining > 0 && chunk_count < MAX_DESC {
        let want = remaining.min(0x1FFFC) & !3;
        let frames = want.div_ceil(4096);

        // Allocate `frames` physically contiguous 4 KiB frames.
        let mut first_phys = 0usize;
        let mut allocated: alloc::vec::Vec<usize> = alloc::vec::Vec::new();
        for _ in 0..frames {
            let Some(frame) = crate::memory::alloc_frame() else {
                crate::serial_println!("ac97: out of memory for PCM chunk");
                for f in allocated.drain(..) {
                    let p = f as u64;
                    let phys = x86_64::PhysAddr::new(p);
                    crate::memory::dealloc_frame(
                        unsafe { x86_64::structures::paging::PhysFrame::from_start_address_unchecked(phys) },
                    );
                }
                return;
            };
            let phys = frame.start_address().as_u64() as usize;
            if first_phys == 0 {
                first_phys = phys;
            } else if phys != allocated.last().copied().unwrap_or(0) + 4096 {
                // Not contiguous: release and retry (rare; the bump
                // allocator normally hands out consecutive frames).
                for f in allocated.drain(..) {
                    let p = f as u64;
                    let phys = x86_64::PhysAddr::new(p);
                    crate::memory::dealloc_frame(
                        unsafe { x86_64::structures::paging::PhysFrame::from_start_address_unchecked(phys) },
                    );
                }
                continue 'chunks;
            }
            allocated.push(phys);
        }

        // Copy the chunk data into the frames (direct map).
        let off = n - remaining;
        let src = unsafe { &FAAAH_PCM.0[off..off + want] };
        let dst = boot::phys_to_virt(first_phys as u64) as usize as *mut u8;
        unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst, want) }

        chunks[chunk_count] = [first_phys, want];
        chunk_count += 1;
        remaining -= want;
    }

    // 3. Build the BDL: (address, length in 16-bit units) pairs.
    let bdl_u32 = boot::phys_to_virt(bdl_phys as u64) as usize as *mut u32;
    unsafe {
        for i in 0..MAX_DESC {
            let desc = if i < chunk_count {
                chunks[i]
            } else {
                [0, 0]
            };
            core::ptr::write(bdl_u32.add(i * 2), desc[0] as u32);
            core::ptr::write(bdl_u32.add(i * 2 + 1), (desc[1] / 2) as u32);
        }
    }

    unsafe {
        CHUNKS = chunks;
    }
    CHUNK_COUNT.store(chunk_count, Ordering::Relaxed);
    BDL_PHYS.store(bdl_phys, Ordering::Relaxed);
    DMA_READY.store(true, Ordering::Relaxed);
    crate::serial_println!(
        "ac97: dma ready bdl_phys={:#x} chunks={} first={:#x}",
        bdl_phys,
        chunk_count,
        chunks[0][0]
    );
}

/// Whether the sound card is present.
pub fn present() -> bool {
    NAM.load(Ordering::Relaxed) != 0
}

/// Plays the embedded "faaah" clip once, asynchronously (no wait).
pub fn play() {
    let nabm = NABM.load(Ordering::Relaxed);
    if nabm == 0 || !DMA_READY.load(Ordering::Relaxed) {
        return;
    }
    let bdl_phys = BDL_PHYS.load(Ordering::Relaxed);
    let count = CHUNK_COUNT.load(Ordering::Relaxed);
    if bdl_phys == 0 || count == 0 {
        return;
    }
    unsafe {
        // Reset the PCM-out stream, then program the BDL and run it.
        Port::new((nabm + PO_CR as usize) as u16).write(CR_RR);
        Port::new((nabm + PO_BDBAR as usize) as u16).write(bdl_phys as u32);
        Port::new((nabm + PO_LVI as usize) as u16).write((count - 1) as u8);
        Port::new((nabm + PO_CR as usize) as u16).write(CR_RPBM);
    }
}

/// Returns `(status, current_byte_count)` for the PCM-out stream. The status
/// `SR_DCH` bit (0x01) is set once playback has finished.
pub fn status() -> (u16, u16) {
    let nabm = NABM.load(Ordering::Relaxed);
    if nabm == 0 {
        return (0xFFFF, 0);
    }
    unsafe {
        (
            Port::new((nabm + PO_SR as usize) as u16).read(),
            Port::new((nabm + PO_PICB as usize) as u16).read(),
        )
    }
}
