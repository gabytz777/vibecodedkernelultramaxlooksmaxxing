//! # pointer
//!
//! Mice and touchpads of today's computers, which are not connected through
//! PS/2: USB mice ([`xhci`]) and touchpads on an I2C bus ([`touchpad`]). Their
//! movements go into the same queue as those of a PS/2 mouse.

mod hid;
mod touchpad;
mod xhci;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use spin::Mutex;

use crate::mouse::{self, MouseEvent};
use crate::{kprintln, paging, pci, timer};
use hid::Movement;
use touchpad::{Bus, Touchpad};
use xhci::Controller;

struct Pointers {
    usb: Vec<Controller>,
    touchpad: Option<Touchpad<AmdI2c>>,
    notes: Vec<String>,
}

static POINTERS: Mutex<Option<Pointers>> = Mutex::new(None);

/// The first I2C controller in AMD's "Mendocino" laptop chips, and what is
/// around it. The addresses are fixed in the chip.
struct AmdI2c {
    registers: u64,
    gpio: u64,
}

const AMD_I2C0: u64 = 0xfedc_2000;
const AMD_MISC: u64 = 0xfed8_1000;
/// One control register for each pin.
const AMD_GPIO: u64 = 0x500;
/// Power switches: two bytes for each device. The first I2C bus is number 5.
const AMD_POWER_I2C0: u64 = 0xe40 + 2 * 5;
/// The touchpad's interrupt pin on the Asus E1504FA.
const TOUCHPAD_PIN: u64 = 8;

impl Bus for AmdI2c {
    fn read(&mut self, register: u32) -> u32 {
        // SAFETY: a register in the mapped page.
        unsafe { read_volatile((self.registers + register as u64) as *const u32) }
    }
    fn write(&mut self, register: u32, value: u32) {
        // SAFETY: as above.
        unsafe { write_volatile((self.registers + register as u64) as *mut u32, value) }
    }
    fn now_us(&mut self) -> u64 {
        timer::now_us()
    }
    fn has_report(&mut self) -> bool {
        // Bit 16 is the pin's level. The touchpad pulls it low.
        // SAFETY: a register in the mapped page.
        unsafe { read_volatile((self.gpio + TOUCHPAD_PIN * 4) as *const u32) >> 16 & 1 == 0 }
    }
}

fn start_touchpad() -> Result<Touchpad<AmdI2c>, &'static str> {
    // Family 17h, model A0h, any stepping.
    let model = core::arch::x86_64::__cpuid(1).eax & 0x0fff_0ff0;
    if crate::utils::cpu_vendor_string() != "AuthenticAMD" || model != 0x008a_0f00 {
        return Err("only supported on AMD Ryzen 7020 laptops");
    }
    let registers = paging::map_mmio(AMD_I2C0, 4096).ok_or("could not map the I2C bus")?;
    let misc = paging::map_mmio(AMD_MISC, 4096).ok_or("could not map the pins")?;
    let mut bus = AmdI2c { registers, gpio: misc + AMD_GPIO };
    if !touchpad::is_controller(&mut bus) {
        // Switched off. Ask for full power and wait until it is up.
        let power = (misc + AMD_POWER_I2C0) as *mut u8;
        // SAFETY: the I2C bus's own power control and status bytes.
        unsafe {
            write_volatile(power, read_volatile(power) & !3 | 1 << 3);
            for _ in 0..100 {
                if read_volatile(power.add(1)) & 7 == 7 {
                    break;
                }
                timer::delay_us(100);
            }
        }
    }
    Touchpad::new(bus)
}

fn start() -> Pointers {
    let mut notes = Vec::new();
    if mouse::is_present() {
        notes.push("PS/2 mouse".into());
    }
    let mut usb = Vec::new();
    for place in pci::find(|place| pci::read(place, 8) >> 8 == 0x0c0330) {
        match Controller::new(place) {
            Ok(mut c) => {
                notes.push(format!("USB controller {place} at {:x}", c.address()));
                notes.extend(c.notes.drain(..).map(|n| format!("  {n}")));
                usb.push(c);
            }
            Err(e) => notes.push(format!("USB controller {place}: {e}")),
        }
    }
    let touchpad = match start_touchpad() {
        Ok(t) => {
            let (vendor, product) = t.id;
            let line = if t.line_works() { "" } else { ", without its interrupt line" };
            notes.push(format!("touchpad {vendor:04x}:{product:04x} at I2C address {:02x}{line}", t.address()));
            Some(t)
        }
        Err(e) => {
            notes.push(format!("touchpad: {e}"));
            None
        }
    };
    notes.iter().for_each(|n| crate::serial_println!("pointer: {n}"));
    Pointers { usb, touchpad, notes }
}

/// Looks for mice and touchpads, the first time it is called. Interrupts must
/// be enabled, because the clock needs them.
pub fn init() {
    let mut p = POINTERS.lock();
    if p.is_none() {
        *p = Some(start());
    }
}

/// Whether there is anything to move the cursor with.
pub fn is_present() -> bool {
    let found = |p: &Pointers| p.touchpad.is_some() || p.usb.iter().any(|c| c.mice() > 0);
    mouse::is_present() || POINTERS.lock().as_ref().is_some_and(found)
}

fn deliver(movements: impl IntoIterator<Item = Movement>) {
    for Movement { dx, dy, left, right } in movements {
        mouse::push_event(MouseEvent { dx: dx as isize, dy: dy as isize, left, right });
    }
}

/// Collects new movements. The desktop calls this all the time.
pub fn poll() {
    let mut slot = POINTERS.lock();
    let Some(p) = slot.as_mut() else { return };
    for c in &mut p.usb {
        deliver(c.poll());
        p.notes.extend(c.notes.drain(..).map(|n| format!("  later, {n}")));
        let extra = p.notes.len().saturating_sub(64);
        p.notes.drain(..extra);
    }
    if let Some(t) = &mut p.touchpad {
        deliver((0..4).map_while(|_| t.poll()));
    }
}

/// The `mouse` command: lists what was found, and counts movements for a while.
pub fn command() {
    init();
    if let Some(p) = POINTERS.lock().as_ref() {
        p.notes.iter().for_each(|n| kprintln!("{n}"));
    }
    kprintln!("Move the mouse or the touchpad now (5 seconds)...");
    while mouse::try_read_event().is_some() {}
    let end = timer::ticks() + 5 * timer::TICKS_PER_SECOND;
    let (mut count, mut last) = (0, None);
    while timer::ticks() < end {
        poll();
        while let Some(e) = mouse::try_read_event() {
            count += 1;
            last = Some(e);
        }
        x86_64::instructions::hlt();
    }
    match last {
        Some(e) => kprintln!("{count} reports, the last one: {} right, {} down", e.dx, e.dy),
        None => kprintln!("No reports arrived."),
    }
}
