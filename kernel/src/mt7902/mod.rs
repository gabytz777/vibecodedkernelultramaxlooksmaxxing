//! # mt7902
//!
//! MediaTek MT7902 Wi-Fi (PCI 14c3:7902): the glue between this kernel and the
//! kernel-agnostic driver in [`driver`]. It finds the card, maps its registers,
//! allocates DMA memory and implements the `wifi` shell command.
//!
//! So far the driver can start the chip and list networks. It cannot join one.
//!
//! The firmware is not in the repository. The root build script copies it from
//! the build machine's linux-firmware package; without it the kernel still
//! builds, and `wifi` says what is missing.

mod driver;

use alloc::boxed::Box;
use alloc::string::String;
use core::arch::x86_64::_rdtsc;
use core::fmt;
use spin::{Mutex, Once};
use x86_64::instructions::port::Port;

use driver::{DMA_PAGES, Dma, Firmware, Hw, Mt7902};

use crate::keyboard::{self, KeyEvent, KeyKind};
use crate::{boot, kprintln, memory, paging, scheduler, timer};

static FIRMWARE: Firmware = Firmware {
    patch: include_bytes!("firmware/patch.bin"),
    ram: include_bytes!("firmware/ram.bin"),
};

/// Size of the card's register area (BAR 0).
const REGISTER_BYTES: u64 = 0x10_0000;

static CARD: Mutex<Option<Mt7902<Card>>> = Mutex::new(None);

/// The driver's view of this kernel.
struct Card {
    regs: u64,
}

impl Hw for Card {
    fn read(&mut self, reg: u32) -> u32 {
        // SAFETY: `regs` maps all of BAR 0 and the driver stays below 1 MiB.
        unsafe { core::ptr::read_volatile((self.regs + reg as u64) as *const u32) }
    }
    fn write(&mut self, reg: u32, value: u32) {
        // SAFETY: as in `read`.
        unsafe { core::ptr::write_volatile((self.regs + reg as u64) as *mut u32, value) }
    }
    fn now_us(&mut self) -> u64 {
        now_us()
    }
    fn delay_us(&mut self, us: u64) {
        let end = now_us() + us;
        while now_us() < end {
            core::hint::spin_loop();
        }
    }
    fn cancelled(&mut self) -> bool {
        matches!(keyboard::try_read_key(), Some(KeyEvent::Key(KeyKind::CtrlC)))
    }
    fn log(&mut self, line: fmt::Arguments) {
        say(line);
    }
}

/// Prints to the screen and to the serial debug console.
fn say(line: fmt::Arguments) {
    kprintln!("{line}");
    crate::serial_println!("wifi: {line}");
}

/// Microseconds from the CPU's timestamp counter; the PIT only ticks every
/// 10 ms. The first call measures the counter against the PIT, so interrupts
/// must be enabled.
fn now_us() -> u64 {
    static PER_US: Once<u64> = Once::new();
    let per_us = *PER_US.call_once(|| {
        const TICKS: u64 = 5;
        let edge = timer::ticks();
        while timer::ticks() == edge {
            core::hint::spin_loop();
        }
        let (tick, start) = (timer::ticks(), tsc());
        while timer::ticks() < tick + TICKS {
            core::hint::spin_loop();
        }
        ((tsc() - start) / (TICKS * timer::MILLIS_PER_TICK * 1000)).max(1)
    });
    tsc() / per_us
}
fn tsc() -> u64 {
    // SAFETY: every x86_64 CPU has this instruction.
    unsafe { _rdtsc() }
}

fn pci_select(bus: u8, dev: u8, func: u8, offset: u8) {
    let addr = 1 << 31
        | (bus as u32) << 16
        | (dev as u32) << 11
        | (func as u32) << 8
        | (offset as u32 & 0xfc);
    // SAFETY: selects a PCI configuration register, with no other effect.
    unsafe { Port::new(0xcf8).write(addr) }
}
fn pci_read(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    pci_select(bus, dev, func, offset);
    // SAFETY: reads the selected configuration register.
    unsafe { Port::new(0xcfc).read() }
}
fn pci_write(bus: u8, dev: u8, func: u8, offset: u8, value: u32) {
    pci_select(bus, dev, func, offset);
    // SAFETY: only used on the MT7902's own command register.
    unsafe { Port::new(0xcfc).write(value) }
}

/// Finds the card on any PCI bus, as `(bus, device, function)`.
fn find_card() -> Option<(u8, u8, u8)> {
    for bus in 0..=255 {
        for dev in 0..32 {
            if pci_read(bus, dev, 0, 0) as u16 == 0xffff {
                continue;
            }
            let multi = pci_read(bus, dev, 0, 0x0c) >> 23 & 1 != 0;
            for func in 0..if multi { 8 } else { 1 } {
                if pci_read(bus, dev, func, 0) == 0x7902_14c3 {
                    return Some((bus, dev, func));
                }
            }
        }
    }
    None
}

fn attach() -> Result<Mt7902<Card>, &'static str> {
    let (bus, dev, func) = find_card().ok_or("no MT7902 card found")?;
    // Memory space and bus mastering on, legacy interrupts off.
    let command = pci_read(bus, dev, func, 4) & 0xffff;
    pci_write(bus, dev, func, 4, command | 0x406);
    let bar = pci_read(bus, dev, func, 0x10);
    let mut base = (bar & !15) as u64;
    if bar >> 1 & 3 == 2 {
        base |= (pci_read(bus, dev, func, 0x14) as u64) << 32;
    }
    if bar & 1 != 0 || base == 0 {
        return Err("the card has no register address");
    }
    let phys = memory::alloc_contiguous(DMA_PAGES).ok_or("not enough memory for Wi-Fi")?;
    let regs = paging::map_mmio(base, REGISTER_BYTES).ok_or("could not map the card")?;
    say(format_args!("MediaTek MT7902 at {bus:02x}:{dev:02x}.{func}, registers at {base:x}"));
    let mem = Dma { virt: boot::phys_to_virt(phys) as *mut u8, phys: phys as u32 };
    Ok(Mt7902::new(Card { regs }, mem, FIRMWARE))
}

/// The `wifi` command: starts the card if needed, then lists networks.
pub fn command(args: &[String]) {
    match args.first().map(String::as_str) {
        None | Some("scan") => {
            if let Err(e) = scan() {
                say(format_args!("Wi-Fi: {e}"));
            }
        }
        Some("stop") => {
            let stopped = stop();
            kprintln!("{}", if stopped { "Wi-Fi stopped." } else { "Wi-Fi is not running." });
        }
        Some(_) => kprintln!("Usage: wifi [scan|stop]"),
    }
}

fn scan() -> Result<(), &'static str> {
    let mut slot = CARD.lock();
    if slot.is_none() {
        *slot = Some(attach()?);
        // Empty the card's receive rings while the shell is idle.
        scheduler::spawn(
            "mt7902",
            Box::new(|ctx| {
                if let Some(Some(card)) = CARD.try_lock().as_deref_mut() {
                    card.poll();
                }
                ctx.sleep(50);
            }),
        );
    }
    let card = slot.as_mut().ok_or("no MT7902 card found")?;
    if !card.ready() {
        card.start()?;
        say(format_args!("MT7902 READY"));
    }
    say(format_args!("Listening for networks... (Ctrl+C stops)"));
    let start = now_us();
    let (networks, finished) = card.scan()?;
    if !networks.is_empty() {
        say(format_args!("signal    channel  security    name"));
    }
    for n in &networks {
        let name = if n.ssid.is_empty() { "(hidden)" } else { &n.ssid };
        say(format_args!("{:>4} dBm  {:>4}     {:<11} {name}", n.dbm, n.channel, n.security.name()));
    }
    say(format_args!(
        "SCAN {}: {} networks, {} ms",
        if finished { "FINISHED" } else { "NOT FINISHED" },
        networks.len(),
        (now_us() - start) / 1000
    ));
    Ok(())
}

/// Stops the card's DMA, and says whether there was a card to stop. Called by
/// `wifi stop` and before the machine resets.
pub fn stop() -> bool {
    match CARD.try_lock().as_deref_mut() {
        Some(Some(card)) => {
            card.stop();
            true
        }
        _ => false,
    }
}
