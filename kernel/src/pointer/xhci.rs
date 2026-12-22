//! USB mice, through an xHCI controller (the kind in every computer since about
//! 2012). Follows the xHCI 1.2 specification; section numbers refer to it.
//!
//! The driver polls and uses no interrupts. It handles mice that are plugged
//! straight into the computer, also later on. Hubs and other kinds of devices
//! are left alone.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

use super::hid::{MouseLayout, Movement};
use crate::timer::{delay_us, now_us};
use crate::{boot, memory, paging, pci};

const REGISTER_BYTES: u64 = 0x10_0000;
const PAGE: usize = 4096;
const TRBS: usize = PAGE / 16;

// Kinds of transfer request blocks (6.4.6).
const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const DATA: u32 = 3;
const STATUS: u32 = 4;
const LINK: u32 = 6;
const ENABLE_SLOT: u32 = 9;
const DISABLE_SLOT: u32 = 10;
const ADDRESS_DEVICE: u32 = 11;
const CONFIGURE_ENDPOINT: u32 = 12;
const EVALUATE_CONTEXT: u32 = 13;
const RESET_ENDPOINT: u32 = 14;
const SET_DEQUEUE: u32 = 16;
const TRANSFER_EVENT: u32 = 32;
const COMMAND_EVENT: u32 = 33;
const PORT_EVENT: u32 = 34;

const SUCCESS: u32 = 1;
const SHORT_PACKET: u32 = 13;

// Port status bits (5.4.8).
const CONNECTED: u32 = 1;
const PORT_ENABLED: u32 = 1 << 1;
const PORT_RESET: u32 = 1 << 4;
const PORT_POWER: u32 = 1 << 9;
const CONNECT_CHANGED: u32 = 1 << 17;
const RESET_CHANGED: u32 = 1 << 21;
const CHANGES: u32 = 0x7f << 17;
/// The bits that keep their value when it is written back. Others act.
const PORT_KEEP: u32 = 0x0e00_c200;

/// Reports that the controller may fill in before we look again.
const REPORTS: usize = 16;
const REPORT_BYTES: usize = 64;

type Result<T = ()> = core::result::Result<T, &'static str>;
type Trb = [u32; 4];

/// A page that the controller can also read and write.
#[derive(Clone, Copy)]
struct Page {
    virt: u64,
    phys: u64,
}

impl Page {
    fn read(&self, at: usize) -> u32 {
        assert!(at + 4 <= PAGE);
        // SAFETY: inside the page, which stays allocated.
        unsafe { read_volatile((self.virt + at as u64) as *const u32) }
    }
    fn write(&self, at: usize, v: u32) {
        assert!(at + 4 <= PAGE);
        // SAFETY: as above.
        unsafe { write_volatile((self.virt + at as u64) as *mut u32, v) }
    }
    fn write64(&self, at: usize, v: u64) {
        self.write(at, v as u32);
        self.write(at + 4, (v >> 32) as u32);
    }
    fn clear(&self) {
        (0..PAGE).step_by(4).for_each(|at| self.write(at, 0));
    }
    fn bytes(&self, at: usize, len: usize) -> Vec<u8> {
        let byte = |i: usize| (self.read(i & !3) >> (i % 4 * 8)) as u8;
        (at..(at + len).min(PAGE)).map(byte).collect()
    }
}

/// A ring that we fill and the controller empties (4.9.2).
struct Ring {
    page: Page,
    next: usize,
    cycle: u32,
}

impl Ring {
    fn new(page: Page) -> Self {
        page.clear();
        let last = (TRBS - 1) * 16;
        page.write64(last, page.phys);
        Ring { page, next: 0, cycle: 1 }
    }
    /// Adds a block and returns its address.
    fn push(&mut self, t: Trb) -> u64 {
        let at = self.next * 16;
        (0..3).for_each(|i| self.page.write(at + i * 4, t[i]));
        fence(Ordering::SeqCst);
        // The cycle bit hands the block over.
        self.page.write(at + 12, t[3] | self.cycle);
        self.next += 1;
        if self.next == TRBS - 1 {
            // The link leads back to the start and flips the cycle bit.
            self.page.write(self.next * 16 + 12, LINK << 10 | 2 | self.cycle);
            self.next = 0;
            self.cycle ^= 1;
        }
        self.page.phys + at as u64
    }
    /// Where the controller should go on, with the cycle bit.
    fn position(&self) -> u64 {
        self.page.phys + self.next as u64 * 16 | self.cycle as u64
    }
}

struct Device {
    port: u32,
    slot: u32,
    speed: u32,
    context: Page,
    buffer: Page,
    control: Ring,
}

struct Mouse {
    device: Device,
    /// The endpoint's number in the controller.
    endpoint: u32,
    ring: Ring,
    reports: Page,
    layout: MouseLayout,
    /// Which report buffer comes next.
    next: usize,
    broken: bool,
}

pub struct Controller {
    base: u64,
    operational: u64,
    runtime: u64,
    doorbells: u64,
    ports: u32,
    context_bytes: usize,
    contexts: Page,
    input: Page,
    commands: Ring,
    events: Page,
    next_event: usize,
    event_cycle: u32,
    spare: Vec<Page>,
    mice: Vec<Mouse>,
    /// Ports where something was plugged in or out.
    changed: Vec<u32>,
    movements: Vec<Movement>,
    /// What was found, for the `mouse` command.
    pub notes: Vec<String>,
}

fn reg_read(at: u64) -> u32 {
    // SAFETY: only called for registers inside the mapped area.
    unsafe { read_volatile(at as *const u32) }
}
fn reg_write(at: u64, v: u32) {
    // SAFETY: as above.
    unsafe { write_volatile(at as *mut u32, v) }
}
fn wait(ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = now_us() + ms * 1000;
    while !done() {
        if now_us() > end {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}
fn new_page() -> Result<Page> {
    let phys = memory::alloc_contiguous(1).ok_or("not enough memory")?;
    let page = Page { virt: boot::phys_to_virt(phys), phys };
    page.clear();
    Ok(page)
}

/// Asks the firmware to let go of the controller (7.1).
fn take_from_firmware(base: u64, parameters: u32) {
    let mut at = (parameters >> 16) as u64 * 4;
    for _ in 0..64 {
        if at == 0 || at + 8 > REGISTER_BYTES {
            return;
        }
        let v = reg_read(base + at);
        if v & 0xff == 1 {
            reg_write(base + at, v | 1 << 24);
            wait(1000, || reg_read(base + at) & 1 << 16 == 0);
            // No more interrupts to the firmware; the top bits clear old ones.
            let control = reg_read(base + at + 4);
            reg_write(base + at + 4, control & !0xe011 | 0xe000_0000);
            return;
        }
        let step = (v >> 8 & 0xff) as u64 * 4;
        at = if step == 0 { 0 } else { at + step };
    }
}

impl Controller {
    /// Starts the controller and looks for mice.
    pub fn new(place: pci::Address) -> Result<Self> {
        let bar = pci::memory_bar(place).ok_or("no register address")?;
        // Memory space and bus mastering on, legacy interrupts off.
        pci::write(place, 4, pci::read(place, 4) & 0xffff | 0x406);
        let base = paging::map_mmio(bar, REGISTER_BYTES).ok_or("could not map the registers")?;
        let (first, sizes) = (reg_read(base), reg_read(base + 4));
        let (scratch, parameters) = (reg_read(base + 8), reg_read(base + 0x10));
        if first == !0 {
            return Err("the controller does not answer");
        }
        let operational = base + (first & 0xff) as u64;
        let doorbells = (reg_read(base + 0x14) & !3) as u64;
        let runtime = (reg_read(base + 0x18) & !31) as u64;
        if doorbells + 1024 > REGISTER_BYTES || runtime + 64 > REGISTER_BYTES {
            return Err("the registers are too far apart");
        }
        take_from_firmware(base, parameters);

        // Stop, reset, and wait until it is ready again (4.2).
        reg_write(operational, reg_read(operational) & !1);
        if !wait(100, || reg_read(operational + 4) & 1 != 0) {
            return Err("the controller did not stop");
        }
        reg_write(operational, 2);
        let ready = || reg_read(operational) & 2 == 0 && reg_read(operational + 4) & 1 << 11 == 0;
        if !wait(1000, ready) {
            return Err("the controller did not reset");
        }
        if reg_read(operational + 8) & 1 == 0 {
            return Err("the controller needs an unusual page size");
        }

        let contexts = new_page()?;
        let pages = (scratch >> 21 & 31) << 5 | scratch >> 27;
        if pages > 0 {
            // Memory for the controller's own use.
            let list = new_page()?;
            for i in 0..(pages as usize).min(PAGE / 8) {
                list.write64(i * 8, new_page()?.phys);
            }
            contexts.write64(0, list.phys);
        }
        let mut c = Controller {
            base,
            operational,
            runtime: base + runtime,
            doorbells: base + doorbells,
            ports: sizes >> 24,
            context_bytes: if parameters & 4 != 0 { 64 } else { 32 },
            contexts,
            input: new_page()?,
            commands: Ring::new(new_page()?),
            events: new_page()?,
            next_event: 0,
            event_cycle: 1,
            spare: Vec::new(),
            mice: Vec::new(),
            changed: Vec::new(),
            movements: Vec::new(),
            notes: Vec::new(),
        };
        let write64 = |at: u64, v: u64| {
            reg_write(at, v as u32);
            reg_write(at + 4, (v >> 32) as u32);
        };
        let segments = new_page()?;
        segments.write64(0, c.events.phys);
        segments.write(8, TRBS as u32);
        reg_write(operational + 0x38, sizes & 0xff);
        write64(operational + 0x30, contexts.phys);
        write64(operational + 0x18, c.commands.position());
        let interrupter = c.runtime + 0x20;
        reg_write(interrupter + 8, 1);
        write64(interrupter + 0x18, c.events.phys);
        write64(interrupter + 0x10, segments.phys);
        reg_write(operational, 1);
        if !wait(100, || reg_read(operational + 4) & 1 == 0) {
            return Err("the controller did not start");
        }

        for port in 1..=c.ports {
            let v = reg_read(c.port(port));
            if v & PORT_POWER == 0 {
                reg_write(c.port(port), v & PORT_KEEP | PORT_POWER);
            }
        }
        // Devices need a moment after power comes on.
        delay_us(150_000);
        while c.take_event().is_some() {}
        c.changed.clear();
        for port in 1..=c.ports {
            c.look_at_port(port);
        }
        Ok(c)
    }

    fn port(&self, port: u32) -> u64 {
        self.operational + 0x400 + (port as u64 - 1) * 16
    }

    // ---- Events ----

    /// The next event. Mouse reports and plugging are handled on the way.
    fn take_event(&mut self) -> Option<Trb> {
        let at = self.next_event * 16;
        let last = self.events.read(at + 12);
        if last & 1 != self.event_cycle {
            return None;
        }
        fence(Ordering::SeqCst);
        let t = [self.events.read(at), self.events.read(at + 4), self.events.read(at + 8), last];
        self.next_event += 1;
        if self.next_event == TRBS {
            self.next_event = 0;
            self.event_cycle ^= 1;
        }
        let done = self.events.phys + self.next_event as u64 * 16;
        reg_write(self.runtime + 0x38, done as u32 | 8);
        reg_write(self.runtime + 0x3c, (done >> 32) as u32);
        match t[3] >> 10 & 63 {
            PORT_EVENT => {
                let port = t[0] >> 24;
                if !self.changed.contains(&port) {
                    self.changed.push(port);
                }
            }
            TRANSFER_EVENT => self.on_report(&t),
            _ => {}
        }
        Some(t)
    }

    fn wait_event(&mut self, ms: u64, wanted: impl Fn(&Trb) -> bool) -> Option<Trb> {
        let end = now_us() + ms * 1000;
        while now_us() < end {
            match self.take_event() {
                Some(t) if wanted(&t) => return Some(t),
                Some(_) => {}
                None => core::hint::spin_loop(),
            }
        }
        None
    }

    fn on_report(&mut self, t: &Trb) {
        let (slot, endpoint, code) = (t[3] >> 24, t[3] >> 16 & 31, t[2] >> 24);
        let same = |m: &&mut Mouse| m.device.slot == slot && m.endpoint == endpoint;
        let Some(m) = self.mice.iter_mut().find(same) else { return };
        if code != SUCCESS && code != SHORT_PACKET {
            // Unplugged, usually. The port event cleans up.
            m.broken = true;
            return;
        }
        let missing = (t[2] & 0xff_ffff) as usize;
        let report = m.reports.bytes(m.next * REPORT_BYTES, REPORT_BYTES - missing.min(REPORT_BYTES));
        if let Some(movement) = m.layout.decode(&report) {
            self.movements.push(movement);
        }
        m.ask_for_report(m.next);
        m.next = (m.next + 1) % REPORTS;
        reg_write(self.doorbells + slot as u64 * 4, endpoint);
    }

    // ---- Commands and control transfers ----

    /// Runs a command and returns the slot it was about.
    fn command(&mut self, kind: u32, parameter: u64, extra: u32) -> Result<u32> {
        let t = [parameter as u32, (parameter >> 32) as u32, 0, kind << 10 | extra];
        let at = self.commands.push(t);
        reg_write(self.doorbells, 0);
        let ours = |e: &Trb| e[3] >> 10 & 63 == COMMAND_EVENT && e[0] == at as u32;
        let e = self.wait_event(1000, ours).ok_or("the controller ignored a command")?;
        if e[2] >> 24 == SUCCESS { Ok(e[3] >> 24) } else { Err("the controller refused a command") }
    }

    /// A control transfer. `length` bytes come in; nothing ever goes out.
    fn control(&mut self, d: &mut Device, request: [u8; 4], index: u16, length: u16) -> Result<Vec<u8>> {
        let [kind, code, low, high] = request;
        let (first, value) = (u16::from_le_bytes([kind, code]), u16::from_le_bytes([low, high]));
        let incoming = length > 0;
        d.buffer.clear();
        d.control.push([
            first as u32 | (value as u32) << 16,
            index as u32 | (length as u32) << 16,
            8,
            SETUP << 10 | 1 << 6 | (incoming as u32 * 3) << 16,
        ]);
        if incoming {
            let phys = d.buffer.phys;
            d.control.push([phys as u32, (phys >> 32) as u32, length as u32, DATA << 10 | 1 << 16]);
        }
        d.control.push([0, 0, 0, STATUS << 10 | 1 << 5 | (!incoming as u32) << 16]);
        reg_write(self.doorbells + d.slot as u64 * 4, 1);
        let slot = d.slot;
        let ours = |e: &Trb| {
            e[3] >> 10 & 63 == TRANSFER_EVENT && e[3] >> 24 == slot && e[3] >> 16 & 31 == 1
        };
        let e = self.wait_event(500, ours).ok_or("the device did not answer")?;
        if !matches!(e[2] >> 24, SUCCESS | SHORT_PACKET) {
            // The endpoint stopped. Let it go on after the failed request.
            self.command(RESET_ENDPOINT, 0, slot << 24 | 1 << 16)?;
            self.command(SET_DEQUEUE, d.control.position(), slot << 24 | 1 << 16)?;
            return Err("the device refused a request");
        }
        Ok(d.buffer.bytes(0, length as usize))
    }

    // ---- Ports and devices ----

    fn page(&mut self) -> Result<Page> {
        match self.spare.pop() {
            Some(p) => {
                p.clear();
                Ok(p)
            }
            None => new_page(),
        }
    }

    fn look_at_port(&mut self, port: u32) {
        // Whatever was here before is gone.
        if let Some(i) = self.mice.iter().position(|m| m.device.port == port) {
            let m = self.mice.remove(i);
            self.release(m.device, &[m.ring.page, m.reports]);
        }
        let place = self.port(port);
        let v = reg_read(place);
        reg_write(place, v & PORT_KEEP | v & CHANGES);
        // Speed 4 and up is USB 3. There are no such mice.
        if v & CONNECTED == 0 || v >> 10 & 15 >= 4 {
            return;
        }
        for attempt in 0..2 {
            match self.start_device(port) {
                Ok(note) => {
                    self.notes.push(format!("port {port}: {note}"));
                    return;
                }
                Err(e) if attempt == 1 => self.notes.push(format!("port {port}: {e}")),
                Err(_) => delay_us(100_000),
            }
        }
    }

    fn release(&mut self, d: Device, more: &[Page]) {
        let _ = self.command(DISABLE_SLOT, 0, d.slot << 24);
        self.contexts.write64(d.slot as usize * 8, 0);
        self.spare.extend([d.context, d.buffer, d.control.page]);
        self.spare.extend(more);
    }

    fn start_device(&mut self, port: u32) -> Result<String> {
        // Resetting the port enables it and shows the device's speed.
        let place = self.port(port);
        reg_write(place, reg_read(place) & PORT_KEEP | PORT_RESET);
        let done = wait(500, || reg_read(place) & RESET_CHANGED != 0);
        let v = reg_read(place);
        reg_write(place, v & PORT_KEEP | v & CHANGES);
        if !done || v & PORT_ENABLED == 0 {
            return Err("the port did not come up");
        }
        delay_us(20_000);
        let speed = v >> 10 & 15;
        let slot = self.command(ENABLE_SLOT, 0, 0)?;
        let mut d = Device {
            port,
            slot,
            speed,
            context: self.page()?,
            buffer: self.page()?,
            control: Ring::new(self.page()?),
        };
        match self.identify(&mut d) {
            Ok((note, Some((endpoint, ring, reports, layout)))) => {
                let mut m = Mouse { device: d, endpoint, ring, reports, layout, next: 0, broken: false };
                (0..REPORTS).for_each(|i| m.ask_for_report(i));
                self.mice.push(m);
                reg_write(self.doorbells + slot as u64 * 4, endpoint);
                Ok(note)
            }
            Ok((note, None)) => {
                self.release(d, &[]);
                Ok(note)
            }
            Err(e) => {
                self.release(d, &[]);
                Err(e)
            }
        }
    }

    /// Fills in the parts of the input context that describe the device.
    fn describe(&self, d: &Device, add: u32, last_endpoint: u32, packet: u32) {
        let (page, size) = (self.input, self.context_bytes);
        page.clear();
        page.write(4, add);
        page.write(size, d.speed << 20 | last_endpoint << 27);
        page.write(size + 4, d.port << 16);
        // The control endpoint: type 4, three tries.
        page.write(size * 2 + 4, 3 << 1 | 4 << 3 | packet << 16);
        page.write64(size * 2 + 8, d.control.position());
        page.write(size * 2 + 16, 8);
    }

    #[allow(clippy::type_complexity)]
    fn identify(&mut self, d: &mut Device) -> Result<(String, Option<(u32, Ring, Page, MouseLayout)>)> {
        let slot = d.slot << 24;
        self.contexts.write64(d.slot as usize * 8, d.context.phys);
        let packet = if d.speed == 3 { 64 } else { 8 };
        self.describe(d, 3, 1, packet);
        self.command(ADDRESS_DEVICE, self.input.phys, slot)?;
        delay_us(5_000);
        // The first bytes tell how large the packets really are.
        let start = self.control(d, [0x80, 6, 0, 1], 0, 8)?;
        if start[7] as u32 != packet && [8, 16, 32, 64].contains(&start[7]) {
            self.describe(d, 2, 1, start[7] as u32);
            self.command(EVALUATE_CONTEXT, self.input.phys, slot)?;
        }
        let about = self.control(d, [0x80, 6, 0, 1], 0, 18)?;
        let id = |at: usize| u16::from_le_bytes([about[at], about[at + 1]]);
        let name = format!("{:04x}:{:04x}", id(8), id(10));
        if about[4] == 9 {
            return Ok((format!("{name} is a hub, and mice behind it are not supported"), None));
        }
        let head = self.control(d, [0x80, 6, 0, 2], 0, 9)?;
        let total = u16::from_le_bytes([head[2], head[3]]).clamp(9, 1024);
        let config = self.control(d, [0x80, 6, 0, 2], 0, total)?;

        for i in interfaces(&config) {
            let request = [0x81, 6, 0, 0x22];
            let Ok(descriptor) = self.control(d, request, i.number as u16, i.descriptor_bytes) else {
                continue;
            };
            let Some(layout) = MouseLayout::parse(&descriptor) else { continue };
            let endpoint = (i.endpoint & 15) as u32 * 2 + 1;
            let ring = Ring::new(self.page()?);
            let reports = self.page()?;
            self.describe(d, 1 | 1 << endpoint, endpoint, packet);
            let at = self.context_bytes * (endpoint as usize + 1);
            // Slow devices count milliseconds, fast ones powers of two (6.2.3.6).
            let interval = if d.speed == 3 {
                i.interval.clamp(1, 16) as u32 - 1
            } else {
                3 + i.interval.max(1).ilog2()
            };
            let size = i.packet as u32 & 0x7ff;
            self.input.write(at, interval << 16);
            self.input.write(at + 4, 3 << 1 | 7 << 3 | size << 16);
            self.input.write64(at + 8, ring.position());
            self.input.write(at + 16, size | size << 16);
            self.command(CONFIGURE_ENDPOINT, self.input.phys, slot)?;
            self.control(d, [0, 9, config[5], 0], 0, 0)?;
            // Full reports instead of the simple ones for BIOSes, and only when
            // something happens. Not every mouse knows these requests.
            if i.simple {
                let _ = self.control(d, [0x21, 0x0b, 1, 0], i.number as u16, 0);
            }
            let _ = self.control(d, [0x21, 0x0a, 0, 0], i.number as u16, 0);
            return Ok((format!("{name} is a mouse"), Some((endpoint, ring, reports, layout))));
        }
        Ok((format!("{name} is not a mouse"), None))
    }

    /// Handles what happened since the last call and returns the movements.
    pub fn poll(&mut self) -> Vec<Movement> {
        // Bit 2 of the status: the controller has failed.
        if reg_read(self.operational + 4) & 4 != 0 {
            return Vec::new();
        }
        for _ in 0..TRBS {
            if self.take_event().is_none() {
                break;
            }
        }
        if let Some(m) = self.mice.iter().find(|m| m.broken) {
            let port = m.device.port;
            if !self.changed.contains(&port) {
                self.changed.push(port);
            }
        }
        if let Some(port) = self.changed.pop() {
            if (1..=self.ports).contains(&port) {
                let broken = self.mice.iter().any(|m| m.device.port == port && m.broken);
                // Our own resets also cause events, but do not set this bit.
                if broken || reg_read(self.port(port)) & CONNECT_CHANGED != 0 {
                    // Let the plug settle.
                    delay_us(100_000);
                    self.look_at_port(port);
                    self.changed.retain(|p| *p != port);
                }
            }
        }
        core::mem::take(&mut self.movements)
    }

    pub fn mice(&self) -> usize {
        self.mice.len()
    }
    pub fn address(&self) -> u64 {
        self.base
    }
}

impl Mouse {
    fn ask_for_report(&mut self, i: usize) {
        let phys = self.reports.phys + (i * REPORT_BYTES) as u64;
        let t = [phys as u32, (phys >> 32) as u32, REPORT_BYTES as u32, NORMAL << 10 | 1 << 5 | 1 << 2];
        self.ring.push(t);
    }
}

struct Interface {
    number: u8,
    /// It also has a simple mode for BIOSes.
    simple: bool,
    descriptor_bytes: u16,
    endpoint: u8,
    packet: u16,
    interval: u8,
}

/// The input devices (class 3) in a configuration descriptor.
fn interfaces(config: &[u8]) -> Vec<Interface> {
    let mut all: Vec<Interface> = Vec::new();
    let mut inside = false;
    let mut rest = config;
    while let [len, kind, ..] = rest {
        let Some(b) = rest.get(..*len as usize).filter(|b| b.len() >= 2) else { break };
        match kind {
            4 if b.len() >= 9 => {
                inside = b[5] == 3 && b[3] == 0;
                if inside {
                    let (number, simple) = (b[2], b[6] == 1);
                    all.push(Interface { number, simple, descriptor_bytes: 0, endpoint: 0, packet: 0, interval: 0 });
                }
            }
            0x21 if inside && b.len() >= 9 => {
                if let Some(i) = all.last_mut() {
                    i.descriptor_bytes = u16::from_le_bytes([b[7], b[8]]);
                }
            }
            // An interrupt endpoint towards the computer.
            5 if inside && b.len() >= 7 && b[2] & 0x80 != 0 && b[3] & 3 == 3 => {
                if let Some(i) = all.last_mut().filter(|i| i.endpoint == 0) {
                    (i.endpoint, i.interval) = (b[2], b[6]);
                    i.packet = u16::from_le_bytes([b[4], b[5]]);
                }
            }
            _ => {}
        }
        rest = &rest[b.len()..];
    }
    all.retain(|i| i.endpoint & 15 != 0 && (1..=1024).contains(&i.descriptor_bytes));
    all
}
