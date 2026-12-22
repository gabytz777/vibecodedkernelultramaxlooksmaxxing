//! # mouse.rs
//!
//! PS/2 mouse driver.
//!
//! The mouse is connected to the *auxiliary* port of the 8042 controller and
//! generates a hardware interrupt on **IRQ 12** (cascaded through the slave
//! PIC). Data arrives on the same I/O port as the keyboard (`0x60`), so we
//! must talk to the controller through command port `0x64` to distinguish
//! which device we are addressing.
//!
//! With the standard *stream* protocol each movement packet is three bytes:
//!
//! - byte 0 (flags): bit 1 = right button, bit 0 = left button, bit 3 always
//!   set, bits 7/6 = overflow, bits 5/4 = Y/X sign.
//! - byte 1: `dx`, a signed 8-bit relative horizontal movement.
//! - byte 2: `dy`, a signed 8-bit relative vertical movement (positive is
//!   *down*, unlike the raw sign convention).
//!
//! The interrupt handler reassembles these bytes and queues a [`MouseEvent`]
//! into an allocation-free ring buffer, just like the keyboard driver. The GUI
//! toolkit polls it with [`try_read_event`].
//!
//! This driver is also released standalone as the `vibecoded-ps2` crate
//! (github.com/gabytz777/vibecoded-ps2) under the vibecoded-ps2 Attribution
//! License, which requires crediting that repository.

use core::sync::atomic::{AtomicUsize, Ordering};

use spin::Mutex;
use x86_64::instructions::port::Port;

use crate::utils::RingBuffer;

/// Maximum number of buffered mouse packets.
const BUFFER_SIZE: usize = 64;

/// One decoded mouse packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseEvent {
    /// Relative horizontal movement (pixels).
    pub dx: isize,
    /// Relative vertical movement (pixels, positive = down).
    pub dy: isize,
    /// Whether the left button is currently pressed.
    pub left: bool,
    /// Whether the right button is currently pressed.
    pub right: bool,
}

/// Reassembly state for the 3-byte stream packets.
struct MouseState {
    events: RingBuffer<MouseEvent, BUFFER_SIZE>,
    phase: usize,
    packet: [u8; 3],
    left: bool,
    right: bool,
}

impl MouseState {
    const fn new() -> Self {
        MouseState {
            events: RingBuffer::new(),
            phase: 0,
            packet: [0; 3],
            left: false,
            right: false,
        }
    }
}

/// The global mouse state.
static MOUSE: Mutex<MouseState> = Mutex::new(MouseState::new());

/// Whether the mouse was successfully initialized.
static PRESENT: AtomicUsize = AtomicUsize::new(0);

/// Returns `true` if the mouse was detected at boot.
pub fn is_present() -> bool {
    PRESENT.load(Ordering::Relaxed) == 1
}

/// Initializes the PS/2 mouse and enables data reporting.
///
/// Should be called once, early in boot (before interrupts are enabled so the
/// ACK handshake is not racy). Returns `false` if the controller never
/// acknowledged, in which case the mouse should be considered absent.
pub fn init() -> bool {
    let ok = init_inner();
    PRESENT.store(if ok { 1 } else { 0 }, Ordering::Relaxed);
    ok
}

fn init_inner() -> bool {
    // Enable the auxiliary (mouse) port on the 8042.
    if !write_command(0xA8) {
        return false;
    }
    // Read the controller command byte (0x20 = read), set bit 1 which enables
    // the auxiliary *interrupt* (IRQ 12). Without this the mouse data would
    // arrive but never generate an interrupt.
    if !write_command(0x20) {
        return false;
    }
    let Some(cmd_byte) = read_data() else {
        return false;
    };
    let cmd_byte = cmd_byte | 0x02;
    if !write_command(0x60) {
        return false;
    }
    if !wait_input_ready() {
        return false;
    }
    unsafe { Port::<u8>::new(0x60).write(cmd_byte) }
    // Set default settings (no scaling, 100 Hz sampling, 4 counts/mm).
    if !mouse_command(0xF6) || !read_ack() {
        return false;
    }
    // Enable data reporting so the mouse starts sending packets.
    if !mouse_command(0xF4) || !read_ack() {
        return false;
    }
    true
}

/// Waits for the controller's input buffer to be empty (so we can send a
/// byte). Returns `false` on timeout so a missing device cannot hang boot.
fn wait_input_ready() -> bool {
    let mut status = Port::<u8>::new(0x64);
    for _ in 0..100_000 {
        if unsafe { status.read() } & 0x02 == 0 {
            return true;
        }
    }
    false
}

/// Waits for the controller's output buffer to hold data. Returns `false` on
/// timeout.
fn wait_output_ready() -> bool {
    let mut status = Port::<u8>::new(0x64);
    for _ in 0..100_000 {
        if unsafe { status.read() } & 0x01 != 0 {
            return true;
        }
    }
    false
}

/// Writes a command byte to the controller's command port (`0x64`).
fn write_command(cmd: u8) -> bool {
    if !wait_input_ready() {
        return false;
    }
    unsafe { Port::<u8>::new(0x64).write(cmd) }
    true
}

/// Sends a byte to the *mouse* by first writing the auxiliary-port prefix
/// `0xD4` to the command port and then the byte itself to the data port.
fn mouse_command(cmd: u8) -> bool {
    if !write_command(0xD4) {
        return false;
    }
    if !wait_input_ready() {
        return false;
    }
    unsafe { Port::<u8>::new(0x60).write(cmd) }
    true
}

/// Reads a byte from the data port, waiting for it to be ready.
fn read_data() -> Option<u8> {
    if !wait_output_ready() {
        return None;
    }
    Some(unsafe { Port::<u8>::new(0x60).read() })
}

/// Reads a byte, hoping it is the `0xFA` ACK. Any other byte (e.g. stray
/// keyboard data) is skipped. Returns `false` on timeout.
fn read_ack() -> bool {
    for _ in 0..100 {
        if let Some(byte) = read_data() {
            if byte == 0xFA {
                return true;
            }
        } else {
            return false;
        }
    }
    false
}

/// Called from the mouse interrupt handler (IRQ 12). Reads one data byte and
/// feeds it into the packet reassembler.
pub fn interrupt() {
    let Some(byte) = read_data() else {
        return;
    };
    let mut mouse = MOUSE.lock();

    // If we are not looking for the flags byte, or this byte does not have
    // bit 3 set, it is not the start of a packet (an ACK or keyboard byte).
    if mouse.phase == 0 && byte & 0x08 == 0 {
        return;
    }

    let phase = mouse.phase;
    mouse.packet[phase] = byte;
    mouse.phase = phase + 1;
    if mouse.phase < 3 {
        return;
    }
    mouse.phase = 0;

    let flags = mouse.packet[0];
    let dx = mouse.packet[1] as i8 as isize;
    // The raw Y byte is signed with *positive = up*; negate it so positive
    // movement means down (screen coordinates), matching the X convention.
    let dy = -(mouse.packet[2] as i8) as isize;
    let left = flags & 0x01 != 0;
    let right = flags & 0x02 != 0;
    mouse.left = left;
    mouse.right = right;

    mouse.events.push(MouseEvent { dx, dy, left, right });
}

/// Removes and returns the next buffered mouse event, or `None` if none.
pub fn try_read_event() -> Option<MouseEvent> {
    // The interrupt handler takes the same lock.
    x86_64::instructions::interrupts::without_interrupts(|| MOUSE.lock().events.pop())
}

/// Queues a movement of a mouse that is not a PS/2 one.
pub fn push_event(event: MouseEvent) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        MOUSE.lock().events.push(event);
    });
}
