//! # mt7902
//!
//! MediaTek MT7902 Wi-Fi (PCI 14c3:7902): the glue between this kernel and the
//! kernel-agnostic driver in [`driver`]. It finds the card, maps its registers,
//! allocates DMA memory and implements the `wifi` shell command, which lists
//! networks, joins one with a WPA2 password and gets an address from it.
//!
//! The firmware is not in the repository. The root build script copies it from
//! the build machine's linux-firmware package; without it the kernel still
//! builds, and `wifi` says what is missing.

mod dhcp;
mod driver;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::_rdtsc;
use core::fmt;
use spin::{Mutex, Once};
use x86_64::instructions::port::Port;

use driver::{DMA_PAGES, Dma, Firmware, Hw, Mt7902, Network};

use crate::keyboard::{self, KeyEvent, KeyKind};
use crate::{boot, kprintln, memory, paging, scheduler, terminal, timer};

static FIRMWARE: Firmware = Firmware {
    patch: include_bytes!("firmware/patch.bin"),
    ram: include_bytes!("firmware/ram.bin"),
};

/// Size of the card's register area (BAR 0).
const REGISTER_BYTES: u64 = 0x10_0000;

static CARD: Mutex<Option<Mt7902<Card>>> = Mutex::new(None);

/// The address we were given on the current network.
static LEASE: Mutex<Option<dhcp::Lease>> = Mutex::new(None);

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
    fn random(&mut self, out: &mut [u8]) {
        // The CPU's random number generator, mixed with timing in case the CPU
        // has none or it is broken.
        static STATE: Mutex<[u8; 20]> = Mutex::new([0; 20]);
        let mut state = STATE.lock();
        for chunk in out.chunks_mut(20) {
            for _ in 0..8 {
                let parts = [cpu_random(), tsc(), timer::ticks()].map(u64::to_le_bytes);
                *state = driver::wpa::sha1(&[&*state, &parts.concat()]);
            }
            let block = driver::wpa::sha1(&[&*state, b"output"]);
            chunk.copy_from_slice(&block[..chunk.len()]);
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
/// A number from the CPU's random number generator, or 0 if it has none.
fn cpu_random() -> u64 {
    if core::arch::x86_64::__cpuid(1).ecx >> 30 & 1 == 0 {
        return 0;
    }
    let value: u64;
    // SAFETY: the CPU has the instruction, which only writes the register.
    unsafe { core::arch::asm!("rdrand {}", out(reg) value, options(nomem, nostack)) }
    value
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
        Some("join") => {
            if let Err(e) = join(&args[1..]) {
                say(format_args!("Wi-Fi: {e}"));
            }
        }
        Some("status") => status(),
        Some("leave") => {
            LEASE.lock().take();
            match CARD.lock().as_mut().filter(|c| c.connected().is_some()) {
                Some(card) => {
                    card.leave();
                    kprintln!("Left the network.");
                }
                None => kprintln!("Not connected to a network."),
            }
        }
        Some("stop") => {
            let stopped = stop();
            kprintln!("{}", if stopped { "Wi-Fi stopped." } else { "Wi-Fi is not running." });
        }
        Some(_) => kprintln!("Usage: wifi [scan|join <name> [password]|status|leave|stop]"),
    }
}

/// Runs `f` with the card, after finding and starting it if necessary.
fn with_card<T>(f: impl FnOnce(&mut Mt7902<Card>) -> driver::Result<T>) -> driver::Result<T> {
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
    f(card)
}

fn scan() -> driver::Result {
    with_card(|card| list_networks(card).map(|_| ()))
}

fn list_networks(card: &mut Mt7902<Card>) -> driver::Result<Vec<Network>> {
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
    Ok(networks)
}

fn join(args: &[String]) -> driver::Result {
    let Some(name) = args.first() else {
        return Err("which network? Usage: wifi join <name> [password]");
    };
    let password = match args.get(1) {
        Some(p) => p.clone(),
        None if terminal::is_capturing() => {
            return Err("the desktop cannot ask for a password. Type wifi join <name> <password>, \
                        or press Escape and use the shell, which hides it");
        }
        None => terminal::read_secret(&format!("Password for {name}: ")).ok_or("stopped")?,
    };
    LEASE.lock().take();
    let lease = with_card(|card| {
        let networks = list_networks(card)?;
        // Several access points may share the name. The strongest comes first.
        let mut found = networks.iter().filter(|n| n.ssid == *name).peekable();
        let first = found.peek().copied().ok_or("no network with that name was heard")?;
        let network = found.find(|n| n.joinable().is_ok()).unwrap_or(first);
        say(format_args!("Joining {name} on channel {}...", network.channel));
        card.join(network, &password)?;
        say(format_args!("JOINED {name}. Asking for an address..."));
        dhcp::request(card)
    })?;
    *LEASE.lock() = Some(lease);
    status();
    Ok(())
}

fn status() {
    let slot = CARD.lock();
    let Some(network) = slot.as_ref().and_then(|c| c.connected()) else {
        kprintln!("Not connected to a network.");
        return;
    };
    say(format_args!("network  {} (channel {}, {} dBm)", network.ssid, network.channel, network.dbm));
    let show = |label: &str, ip: Option<dhcp::Ip>| match ip {
        Some([a, b, c, d]) => say(format_args!("{label}  {a}.{b}.{c}.{d}")),
        None => say(format_args!("{label}  none")),
    };
    let lease = *LEASE.lock();
    show("address", lease.map(|l| l.address));
    if let Some(lease) = lease {
        show("netmask", Some(lease.mask));
        show("router ", lease.router);
        show("dns    ", lease.dns);
    }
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
