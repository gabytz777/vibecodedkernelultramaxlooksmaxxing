//! # keyboard.rs
//!
//! PS/2 keyboard driver.
//!
//! The keyboard communicates through I/O port `0x60` (data) and produces one
//! *scancode* per key press and one per key release. We use *scancode set 1*
//! (the classic PC set) and translate the scancodes to a `KeyEvent`:
//!
//! - printable characters become a `char`
//! - special keys (Enter, Backspace, arrows, ...) become a `KeyKind`
//!
//! The keyboard interrupt handler pushes events into a small, allocation-free
//! ring buffer; the terminal polls it with [`read_key`] / [`try_read_key`].
//!
//! This driver is also released standalone as the `vibecoded-ps2` crate
//! (github.com/gabytz777/vibecoded-ps2) under the vibecoded-ps2 Attribution
//! License, which requires crediting that repository.

use spin::Mutex;
use x86_64::instructions::port::Port;

use crate::utils::RingBuffer;

/// Maximum number of buffered key events.
const BUFFER_SIZE: usize = 256;

/// A key event produced by the keyboard driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    /// A printable character.
    Char(char),
    /// A special (non-printable) key.
    Key(KeyKind),
}

/// Special keys that are not representable as characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Enter,
    Backspace,
    Tab,
    Escape,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    Delete,
    PageUp,
    PageDown,
    /// Ctrl+C
    CtrlC,
    /// Ctrl+Q
    CtrlQ,
    /// Ctrl+X
    CtrlX,
    /// Ctrl+D
    CtrlD,
    /// Ctrl+L
    CtrlL,
}

/// The global event queue plus modifier-key state.
static BUFFER: Mutex<KeyboardBuffer> = Mutex::new(KeyboardBuffer::new());

/// Holds the event ring buffer and the current modifier state.
struct KeyboardBuffer {
    events: RingBuffer<KeyEvent, BUFFER_SIZE>,
    shift: bool,
    ctrl: bool,
    alt: bool,
    caps_lock: bool,
}

impl KeyboardBuffer {
    const fn new() -> Self {
        KeyboardBuffer {
            events: RingBuffer::new(),
            shift: false,
            ctrl: false,
            alt: false,
            caps_lock: false,
        }
    }
}

/// Initializes the PS/2 controller for scancode set 1.
pub fn init() {
    // No configuration is strictly necessary: the keyboard boots in scancode
    // set 1. We just clear any pending input, but only while the output buffer
    // actually has data (bit 0 of the status port), otherwise the loop would
    // spin forever reading garbage from an empty buffer.
    unsafe {
        let mut status = Port::<u8>::new(0x64);
        let mut data = Port::<u8>::new(0x60);
        while status.read() & 0x01 != 0 {
            let _ = data.read();
        }
    }
}

/// Called from the keyboard interrupt handler. Reads the scancode from the
/// data port, updates the modifier state and queues a `KeyEvent`.
pub fn interrupt() {
    let scancode = unsafe { Port::<u8>::new(0x60).read() };
    let mut buffer = BUFFER.lock();

    // A scancode with the high bit set is a key *release*.
    let released = scancode & 0x80 != 0;
    let code = scancode & 0x7F;

    // Update modifier state first.
    match code {
        0x2A | 0x36 => buffer.shift = !released,
        0x1D => buffer.ctrl = !released,
        0x38 => buffer.alt = !released,
        0x3A if !released => buffer.caps_lock = !buffer.caps_lock,
        _ => {}
    }

    // Only key presses produce events (we ignore repeats).
    if released {
        return;
    }

    let event = translate(code, &buffer);
    if let Some(event) = event {
        buffer.events.push(event);
    }
}

/// Translates a scancode into a `KeyEvent` given the current modifier state.
fn translate(code: u8, state: &KeyboardBuffer) -> Option<KeyEvent> {
    // Special keys are handled first so that they are not shadowed by the
    // character lookup below.
    let special = match code {
        0x1C => Some(KeyKind::Enter),
        0x0E => Some(KeyKind::Backspace),
        0x0F => Some(KeyKind::Tab),
        0x01 => Some(KeyKind::Escape),
        0x48 => Some(KeyKind::ArrowUp),
        0x50 => Some(KeyKind::ArrowDown),
        0x4B => Some(KeyKind::ArrowLeft),
        0x4D => Some(KeyKind::ArrowRight),
        0x47 => Some(KeyKind::Home),
        0x4F => Some(KeyKind::End),
        0x53 => Some(KeyKind::Delete),
        0x49 => Some(KeyKind::PageUp),
        0x51 => Some(KeyKind::PageDown),
        _ => None,
    };
    if let Some(kind) = special {
        return Some(KeyEvent::Key(kind));
    }

    let ctrl = state.ctrl;
    let base = match code {
        // Letters
        0x10 => 'q',
        0x11 => 'w',
        0x12 => 'e',
        0x13 => 'r',
        0x14 => 't',
        0x15 => 'y',
        0x16 => 'u',
        0x17 => 'i',
        0x18 => 'o',
        0x19 => 'p',
        0x1E => 'a',
        0x1F => 's',
        0x20 => 'd',
        0x21 => 'f',
        0x22 => 'g',
        0x23 => 'h',
        0x24 => 'j',
        0x25 => 'k',
        0x26 => 'l',
        0x2C => 'z',
        0x2D => 'x',
        0x2E => 'c',
        0x2F => 'v',
        0x30 => 'b',
        0x31 => 'n',
        0x32 => 'm',
        // Digits
        0x02 => '1',
        0x03 => '2',
        0x04 => '3',
        0x05 => '4',
        0x06 => '5',
        0x07 => '6',
        0x08 => '7',
        0x09 => '8',
        0x0A => '9',
        0x0B => '0',
        // Symbols
        0x0C => '-',
        0x0D => '=',
        0x1A => '[',
        0x1B => ']',
        0x27 => ';',
        0x28 => '\'',
        0x29 => '`',
        0x2B => '\\',
        0x33 => ',',
        0x34 => '.',
        0x35 => '/',
        0x39 => ' ',
        _ => return None,
    };

    // Ctrl shortcuts are handled before character translation.
    if ctrl {
        return match base {
            'c' => Some(KeyEvent::Key(KeyKind::CtrlC)),
            'q' => Some(KeyEvent::Key(KeyKind::CtrlQ)),
            'x' => Some(KeyEvent::Key(KeyKind::CtrlX)),
            'd' => Some(KeyEvent::Key(KeyKind::CtrlD)),
            'l' => Some(KeyEvent::Key(KeyKind::CtrlL)),
            _ => None,
        };
    }

    // Apply shift and caps-lock to letters.
    let shifted = state.shift != state.caps_lock;
    let c = if shifted {
        shift_char(base)
    } else {
        base
    };
    Some(KeyEvent::Char(c))
}

/// Maps an unshifted key character to its shifted form.
fn shift_char(c: char) -> char {
    match c {
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        ';' => ':',
        '\'' => '"',
        '`' => '~',
        '\\' => '|',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        c if c.is_ascii_lowercase() => c.to_ascii_uppercase(),
        other => other,
    }
}

/// Removes and returns the next key event, blocking until one is available.
/// While waiting, the CPU is halted so that the timer still interrupts us and
/// the blinking cursor can be updated.
pub fn read_key() -> KeyEvent {
    loop {
        if let Some(event) = try_read_key() {
            return event;
        }
        // Let the terminal blink its cursor while we wait.
        crate::terminal::tick_cursor();
        // Give the cooperative scheduler a chance to run background
        // processes; only halt the CPU if there is nothing to do.
        if !crate::scheduler::run_pending() {
            x86_64::instructions::hlt();
        }
    }
}

/// Removes and returns the next key event if one is buffered.
pub fn try_read_key() -> Option<KeyEvent> {
    BUFFER.lock().events.pop()
}

/// Checks whether any key events are currently buffered.
pub fn keys_pending() -> bool {
    !BUFFER.lock().events.is_empty()
}

/// Discards all buffered key events. Called when a mode switch (like entering
/// the GUI) makes stale keypresses irrelevant.
pub fn flush() {
    BUFFER.lock().events.clear();
}
