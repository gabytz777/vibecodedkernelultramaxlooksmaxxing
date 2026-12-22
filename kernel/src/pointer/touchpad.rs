//! Touchpads on an I2C bus (the "HID over I2C" protocol, version 1.00), behind
//! the DesignWare I2C controller that AMD laptops have.
//!
//! A touchpad acts as an ordinary mouse until someone switches it to
//! multi-touch reports. This driver leaves it that way: the touchpad's own
//! firmware turns finger movements and taps into mouse reports.

use alloc::vec;
use alloc::vec::Vec;

use super::hid::{MouseLayout, Movement};

/// What the driver needs from its host.
pub trait Bus {
    /// Accesses a register of the I2C controller.
    fn read(&mut self, register: u32) -> u32;
    fn write(&mut self, register: u32, value: u32);
    fn now_us(&mut self) -> u64;
    /// Whether the touchpad pulls its interrupt line, because it has a report.
    fn has_report(&mut self) -> bool;
}

// Registers of the I2C controller.
const CONTROL: u32 = 0x00;
const TARGET: u32 = 0x04;
const DATA: u32 = 0x10;
const FAST_HIGH: u32 = 0x1c;
const FAST_LOW: u32 = 0x20;
const INTERRUPT_MASK: u32 = 0x30;
const RAW_INTERRUPTS: u32 = 0x34;
const CLEAR_INTERRUPTS: u32 = 0x40;
const ENABLE: u32 = 0x6c;
const STATUS: u32 = 0x70;
const RECEIVED: u32 = 0x78;
const ENABLE_STATUS: u32 = 0x9c;
const PART: u32 = 0xfc;

/// What [`PART`] reads as when there is a DesignWare controller.
const DESIGNWARE: u32 = 0x4457_0140;
const ABORTED: u32 = 1 << 6;
const STOPPED: u32 = 1 << 9;
/// How many bytes may be on their way. The controller buffers at least 16.
const IN_FLIGHT: usize = 8;

/// Whether the registers belong to a controller that is switched on.
pub fn is_controller<B: Bus>(bus: &mut B) -> bool {
    bus.read(PART) == DESIGNWARE
}

pub struct Touchpad<B: Bus> {
    pub bus: B,
    address: u8,
    layout: MouseLayout,
    /// Vendor and product number.
    pub id: (u16, u16),
    max_report: usize,
    /// The interrupt line has been seen working.
    line_works: bool,
    last: Vec<u8>,
}

fn wait<B: Bus>(bus: &mut B, us: u64, mut done: impl FnMut(&mut B) -> bool) -> bool {
    let end = bus.now_us() + us;
    loop {
        if done(bus) {
            return true;
        }
        if bus.now_us() > end {
            return false;
        }
    }
}

fn set_up<B: Bus>(bus: &mut B, address: u8) -> bool {
    bus.write(ENABLE, 0);
    if !wait(bus, 10_000, |b| b.read(ENABLE_STATUS) & 1 == 0) {
        return false;
    }
    // Master only, 400 kHz, with repeated starts.
    bus.write(CONTROL, 0x65);
    // AMD feeds the controller 150 MHz: 0.9 us high and 1.6 us low.
    bus.write(FAST_HIGH, 135);
    bus.write(FAST_LOW, 240);
    bus.write(INTERRUPT_MASK, 0);
    bus.write(TARGET, address as u32);
    bus.write(ENABLE, 1);
    bus.read(CLEAR_INTERRUPTS);
    true
}

/// Writes `out`, then reads into `into`, all in one transfer. Returns whether
/// the device answered.
fn transfer<B: Bus>(bus: &mut B, out: &[u8], into: &mut [u8]) -> bool {
    bus.read(CLEAR_INTERRUPTS);
    let total = out.len() + into.len();
    let (mut sent, mut got) = (0usize, 0usize);
    let end = bus.now_us() + 20_000 + 100 * total as u64;
    loop {
        if bus.read(RAW_INTERRUPTS) & ABORTED != 0 || bus.now_us() > end {
            // Nobody is there, or the bus is stuck. Start afresh.
            bus.read(CLEAR_INTERRUPTS);
            bus.write(ENABLE, 0);
            wait(bus, 10_000, |b| b.read(ENABLE_STATUS) & 1 == 0);
            bus.write(ENABLE, 1);
            return false;
        }
        while bus.read(RECEIVED) != 0 {
            let byte = bus.read(DATA) as u8;
            if let Some(slot) = into.get_mut(got) {
                *slot = byte;
            }
            got += 1;
        }
        let read_so_far = sent.saturating_sub(out.len());
        // Bit 1 of the status: there is room for another command.
        if sent < total && read_so_far - got.min(read_so_far) < IN_FLIGHT && bus.read(STATUS) & 2 != 0 {
            let stop = ((sent + 1 == total) as u32) << 9;
            let command = match out.get(sent) {
                Some(b) => *b as u32,
                // A read; the first one after a write needs a repeated start.
                None => 1 << 8 | ((sent == out.len() && sent > 0) as u32) << 10,
            };
            bus.write(DATA, command | stop);
            sent += 1;
        } else if sent == total && got >= into.len() && bus.read(RAW_INTERRUPTS) & STOPPED != 0 {
            return true;
        }
    }
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// Looks for the 30-byte HID descriptor. Which register holds it is only
/// written in the ACPI tables, but in practice it is one of these two.
fn find_descriptor<B: Bus>(bus: &mut B) -> Option<[u8; 30]> {
    for register in [0x01u8, 0x20] {
        let mut d = [0u8; 30];
        if !transfer(bus, &[register, 0], &mut d) {
            return None;
        }
        if le16(&d, 0) == 30 && le16(&d, 2) == 0x0100 {
            return Some(d);
        }
    }
    None
}

impl<B: Bus> Touchpad<B> {
    /// Finds and starts the touchpad. The error says what went wrong.
    pub fn new(mut bus: B) -> Result<Self, &'static str> {
        if !is_controller(&mut bus) {
            return Err("no I2C controller");
        }
        // The usual addresses first, then all others.
        let usual = [0x15u8, 0x2c, 0x2a];
        let others = (0x08..0x78).filter(|a| !usual.contains(a));
        let mut found = None;
        for address in usual.into_iter().chain(others) {
            if !set_up(&mut bus, address) {
                return Err("the I2C controller is stuck");
            }
            if let Some(d) = find_descriptor(&mut bus) {
                found = Some((address, d));
                break;
            }
        }
        let (address, d) = found.ok_or("nothing on the I2C bus answered as a touchpad")?;
        let (length, register) = (le16(&d, 4) as usize, le16(&d, 6));
        let max_report = le16(&d, 10) as usize;
        let command = le16(&d, 16).to_le_bytes();
        if !(1..=4096).contains(&length) || !(3..=1024).contains(&max_report) {
            return Err("the touchpad's description makes no sense");
        }

        // Switch on, then reset. That also selects mouse reports.
        transfer(&mut bus, &[command[0], command[1], 0x00, 0x08], &mut []);
        let start = bus.now_us();
        wait(&mut bus, 100_000, |b| b.now_us() > start + 60_000);
        if !transfer(&mut bus, &[command[0], command[1], 0x00, 0x01], &mut []) {
            return Err("the touchpad did not accept a reset");
        }
        // It pulls the line when it is done, and then answers with an empty
        // report.
        let line_works = wait(&mut bus, 1_000_000, |b| b.has_report());
        let mut empty = [0u8; 2];
        transfer(&mut bus, &[], &mut empty);

        let mut descriptor = vec![0u8; length];
        if !transfer(&mut bus, &register.to_le_bytes(), &mut descriptor) {
            return Err("the touchpad did not describe its reports");
        }
        let layout = MouseLayout::parse(&descriptor).ok_or("the touchpad has no mouse mode")?;
        let id = (le16(&d, 20), le16(&d, 22));
        Ok(Touchpad { bus, address, layout, id, max_report, line_works, last: Vec::new() })
    }

    pub fn address(&self) -> u8 {
        self.address
    }
    pub fn line_works(&self) -> bool {
        self.line_works
    }

    /// The next movement, if there is one.
    pub fn poll(&mut self) -> Option<Movement> {
        // Reports of other kinds are skipped, but not forever.
        for _ in 0..4 {
            if self.line_works && !self.bus.has_report() {
                return None;
            }
            let mut b = vec![0u8; self.max_report];
            if !transfer(&mut self.bus, &[], &mut b) {
                return None;
            }
            let length = le16(&b, 0) as usize;
            if !(3..=self.max_report).contains(&length) {
                return None;
            }
            b.truncate(length);
            // Without the line there is no telling whether a report is new.
            if !self.line_works && b == self.last {
                return None;
            }
            let movement = self.layout.decode(&b[2..]);
            self.last = b;
            if movement.is_some() {
                return movement;
            }
        }
        None
    }
}
