//! # utils.rs
//!
//! Small helper functions that do not belong to any single hardware or
//! software subsystem: number parsing, hex dumping, a fixed-size ring buffer
//! and CPUID wrappers.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Parses an unsigned decimal number from a string (optionally with a
/// `0x` hexadecimal or `0b` binary prefix).
pub fn parse_u64(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        u64::from_str_radix(bin, 2).ok()
    } else {
        s.parse::<u64>().ok()
    }
}

/// Parses a 32-bit unsigned number (with `0x`/`0b` prefixes).
pub fn parse_u32(s: &str) -> Option<u32> {
    parse_u64(s).and_then(|v| u32::try_from(v).ok())
}

/// Parses a signed decimal number.
pub fn parse_i64(s: &str) -> Option<i64> {
    s.trim().parse::<i64>().ok()
}

/// Parses a Unix-style octal permission value such as `755` or `0644`.
pub fn parse_octal(s: &str) -> Option<u16> {
    let s = s.trim().trim_start_matches('0');
    u16::from_str_radix(s, 8).ok()
}

/// Formats an octal permission number like `rwxr-xr-x`.
pub fn mode_string(mode: u16) -> String {
    let mut out = String::with_capacity(10);
    // The `0o040000` bit marks a directory in the Unix file-type field. We
    // use that bit as our "is directory" marker.
    let is_dir = mode & 0o170000 == 0o040000;
    out.push(if is_dir { 'd' } else { '-' });

    // For each of the three permission groups (owner, group, other), decode
    // read / write / execute plus the sticky/setuid special bits.
    let bases = [
        ((0o400, 0o200, 0o100), 0o4000),
        ((0o040, 0o020, 0o010), 0o2000),
        ((0o004, 0o002, 0o001), 0o1000),
    ];
    for ((r, w, x), special) in bases {
        out.push(if mode & r != 0 { 'r' } else { '-' });
        out.push(if mode & w != 0 { 'w' } else { '-' });
        if mode & x != 0 {
            if mode & special != 0 {
                // setuid/setgid on an executable shows as 's', sticky as 't'.
                out.push(if special == 0o1000 { 't' } else { 's' });
            } else {
                out.push('x');
            }
        } else if mode & special != 0 {
            out.push(if special == 0o1000 { 'T' } else { 'S' });
        } else {
            out.push('-');
        }
    }
    out
}

/// Converts a byte slice into a formatted hex dump, e.g.
/// `00000000  48 65 6c 6c 6f ...  |Hello...|`. Returns one line per 16 bytes.
pub fn hex_dump(bytes: &[u8]) -> Vec<String> {
    let mut lines = Vec::new();
    for (offset, chunk) in bytes.chunks(16).enumerate() {
        let mut line = String::new();
        line.push_str(&format!("{offset:08x}  "));
        for i in 0..16 {
            if i < chunk.len() {
                line.push_str(&format!("{:02x} ", chunk[i]));
            } else {
                line.push_str("   ");
            }
            if i == 7 {
                line.push(' ');
            }
        }
        line.push_str(" |");
        for b in chunk {
            let c = if (0x20..0x7f).contains(b) { *b as char } else { '.' };
            line.push(c);
        }
        line.push('|');
        lines.push(line);
    }
    lines
}

/// Runs the `CPUID` instruction.
///
/// `cpuid` reports information about the CPU: vendor string, family, model,
/// stepping, and supported features. It is a ring-0 safe instruction.
#[inline]
pub fn cpuid(eax_in: u32, ecx_in: u32) -> (u32, u32, u32, u32) {
    let result = unsafe { core::arch::x86_64::__cpuid_count(eax_in, ecx_in) };
    (result.eax, result.ebx, result.ecx, result.edx)
}

/// Reads the 12-byte vendor string (leaf 0).
pub fn cpu_vendor_string() -> String {
    let (_, ebx, edx, ecx) = cpuid(0, 0);
    let mut s = String::with_capacity(12);
    s.push_str(&u32_bytes(ebx));
    s.push_str(&u32_bytes(edx));
    s.push_str(&u32_bytes(ecx));
    s
}

fn u32_bytes(v: u32) -> String {
    let bytes = v.to_le_bytes();
    bytes
        .iter()
        .map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' })
        .collect()
}

/// Extracts family / model / stepping from leaf 1 (EAX).
pub fn cpu_model_info() -> (u32, u32, u32) {
    let (eax, _, _, _) = cpuid(1, 0);
    let stepping = eax & 0x0f;
    let model = (eax >> 4) & 0x0f;
    let family = (eax >> 8) & 0x0f;
    (family, model, stepping)
}

/// Returns `true` if the CPU supports 64-bit long mode (leaf 0x80000001).
pub fn cpu_has_long_mode() -> bool {
    let (_, _, _, edx) = cpuid(0x8000_0001, 0);
    edx & (1 << 29) != 0
}

/// A fixed-size ring buffer used by the keyboard driver to queue key events
/// without ever allocating memory (the keyboard IRQ may fire at any time).
pub struct RingBuffer<T: Copy, const N: usize> {
    data: [core::mem::MaybeUninit<T>; N],
    head: usize,
    len: usize,
}

impl<T: Copy, const N: usize> RingBuffer<T, N> {
    /// Creates a new empty ring buffer.
    pub const fn new() -> Self {
        RingBuffer {
            data: [core::mem::MaybeUninit::uninit(); N],
            head: 0,
            len: 0,
        }
    }

    /// Appends a value, dropping the oldest value if the buffer is full.
    pub fn push(&mut self, value: T) {
        let idx = (self.head + self.len) % N;
        self.data[idx] = core::mem::MaybeUninit::new(value);
        if self.len < N {
            self.len += 1;
        } else {
            self.head = (self.head + 1) % N;
        }
    }

    /// Removes and returns the oldest value, or `None` if empty.
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let value = unsafe { self.data[self.head].assume_init() };
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(value)
    }

    /// Returns `true` if the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Empties the buffer.
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}
