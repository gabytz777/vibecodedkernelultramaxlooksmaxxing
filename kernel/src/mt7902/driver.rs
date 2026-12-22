// SPDX-License-Identifier: BSD-3-Clause-Clear
//! MediaTek MT7902 Wi-Fi: power-up, DMA rings, firmware loading and passive
//! scanning. [`join`] adds joining a network.
//!
//! Adapted from the Linux mt76 driver:
//!   Copyright (C) 2020-2021 MediaTek Inc.
//!   Copyright (C) 2016 Felix Fietkau <nbd@nbd.name>
//! See LICENSE.mt76.
//!
//! This file is kernel-agnostic: everything it needs from its host goes
//! through the [`Hw`] trait, which is how `tests/mt7902-sim` runs it against a
//! simulated chip on a normal PC. It is fully polled and uses no interrupts.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

#[path = "wpa.rs"]
pub mod wpa;

/// What the driver needs from its host.
pub trait Hw {
    /// Reads / writes a 32-bit register in BAR 0.
    fn read(&mut self, reg: u32) -> u32;
    fn write(&mut self, reg: u32, value: u32);
    fn now_us(&mut self) -> u64;
    fn delay_us(&mut self, us: u64);
    /// Fills `out` with random bytes for key exchanges.
    fn random(&mut self, out: &mut [u8]);
    /// Whether the user asked to stop what is running.
    fn cancelled(&mut self) -> bool;
    fn log(&mut self, line: fmt::Arguments);
}

/// Physically contiguous memory shared with the chip.
pub struct Dma {
    pub virt: *mut u8,
    pub phys: u32,
}
// SAFETY: the memory is owned by the driver and only reached through it.
unsafe impl Send for Dma {}

/// The two firmware files from linux-firmware.
#[derive(Clone, Copy)]
pub struct Firmware {
    pub patch: &'static [u8],
    pub ram: &'static [u8],
}

pub type Result<T = ()> = core::result::Result<T, &'static str>;

macro_rules! log {
    ($self:ident, $($arg:tt)*) => { $self.hw.log(format_args!($($arg)*)) };
}

// Below the macro, so that it can be used there.
#[path = "join.rs"]
mod join;

// Registers.
const LPCTL: u32 = 0xe0010;
const MISC: u32 = 0xe00f0;
const WINDOW: u32 = 0xfe24c;
const DMASHDL: u32 = 0xd6004;
const DUMMY: u32 = 0x2120;
const SWDEF_MODE: u32 = 0x9f23c;
const WTBL_UPDATE: u32 = 0x34230;
const fn dma(offset: u32) -> u32 {
    0xd4000 + offset
}
const GLO: u32 = dma(0x208);

const DONE: u32 = 1 << 31;

// ---------------------------------------------------------------------------
// DMA rings
// ---------------------------------------------------------------------------

/// One ring: `n` 16-byte descriptors, then `n` buffers of `size` bytes.
#[derive(Clone, Copy)]
struct Ring {
    reg: u32,
    n: u32,
    size: u32,
    offset: usize,
    next: u32,
}

const fn pages(bytes: usize) -> usize {
    bytes.div_ceil(4096)
}

impl Ring {
    const fn new(reg: u32, n: u32, size: u32, offset: usize) -> Ring {
        Ring { reg: dma(reg), n, size, offset, next: 0 }
    }
    const fn end(&self) -> usize {
        self.buffer(0) + pages((self.n * self.size) as usize) * 4096
    }
    const fn desc(&self, i: u32) -> usize {
        self.offset + i as usize * 16
    }
    const fn buffer(&self, i: u32) -> usize {
        self.offset + pages(self.n as usize * 16) * 4096 + (i * self.size) as usize
    }
}

const TX_DATA: Ring = Ring::new(0x300, 16, 2048, 0);
const TX_CMD: Ring = Ring::new(0x3f0, 16, 2048, TX_DATA.end());
const TX_FW: Ring = Ring::new(0x400, 16, 4096, TX_CMD.end());
const EVENTS: Ring = Ring::new(0x500, 128, 2048, TX_FW.end());
const RX_DATA: Ring = Ring::new(0x520, 64, 2048, EVENTS.end());

/// How much contiguous DMA memory [`Mt7902::new`] expects.
pub const DMA_PAGES: usize = RX_DATA.end() / 4096;

// Ring numbers, indexes into `Mt7902::rings`.
const DATA: usize = 0;
const CMD: usize = 1;
const FW: usize = 2;
const EV: usize = 3;
const RX: usize = 4;

// ---------------------------------------------------------------------------
// Scan results
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Security {
    Open,
    Wep,
    Wpa,
    Wpa2,
    Wpa2Wpa3,
    Wpa3,
    Enterprise,
}

impl Security {
    pub fn name(self) -> &'static str {
        match self {
            Security::Open => "open",
            Security::Wep => "WEP",
            Security::Wpa => "WPA",
            Security::Wpa2 => "WPA2",
            Security::Wpa2Wpa3 => "WPA2/WPA3",
            Security::Wpa3 => "WPA3",
            Security::Enterprise => "enterprise",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Network {
    pub bssid: [u8; 6],
    pub channel: u8,
    pub dbm: i32,
    pub security: Security,
    /// The printable name. Empty for a hidden network.
    pub ssid: String,
    /// The name as the access point sends it.
    raw_ssid: Vec<u8>,
    /// Supported rates in units of 500 kbit/s; the top bit marks required ones.
    rates: Vec<u8>,
    /// The body of the RSN element, which describes the login.
    rsn: Vec<u8>,
    beacon_interval: u16,
    /// Broadcasts follow every how many beacons.
    dtim: u8,
}

/// More access points than this are ignored.
pub const MAX_NETWORKS: usize = 64;

/// 2.4 GHz channels first, then 5 GHz.
const CHANNELS: [u8; 38] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112,
    116, 120, 124, 128, 132, 136, 140, 144, 149, 153, 157, 161, 165,
];
const CHANNELS_2G: usize = 13;

// Little- and big-endian helpers. Callers check lengths first.
fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// The four kinds of command the chip's processor takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Understood by the boot ROM, before the firmware runs.
    Boot,
    Normal,
    Unified,
    Extended(u8),
}

/// Whether a received buffer is an event from the chip's processor, rather
/// than a radio frame that was delivered through the event ring.
fn is_event(b: &[u8]) -> bool {
    b.len() >= 36 && {
        let d = le32(b, 0);
        d >> 27 == 7 && (d >> 16) & 15 != 1
    }
}
const EVENT_SCAN_DONE: u8 = 0x0d;
const EVENT_BEACONS_LOST: u8 = 0x13;
/// Unified event: the chip switched to the channel we asked for.
const EVENT_CHANNEL: u8 = 0x27;

pub struct Mt7902<H: Hw> {
    pub hw: H,
    mem: Dma,
    fw: Firmware,
    rings: [Ring; 5],
    seq: u8,
    reply: Vec<u8>,
    mac: [u8; 6],
    ready: bool,
    scan_seq: u8,
    scan_done: bool,
    networks: Vec<Network>,
    /// One bit for each data buffer that the chip may still read.
    tx_busy: u32,
    channel_token: u8,
    joined_before: bool,
    link: Option<join::Link>,
}

impl<H: Hw> Mt7902<H> {
    /// `mem` must be [`DMA_PAGES`] pages long and stay valid forever.
    pub fn new(hw: H, mem: Dma, fw: Firmware) -> Self {
        Mt7902 {
            hw,
            mem,
            fw,
            rings: [TX_DATA, TX_CMD, TX_FW, EVENTS, RX_DATA],
            seq: 0,
            reply: Vec::new(),
            mac: [0; 6],
            ready: false,
            scan_seq: 0,
            scan_done: false,
            networks: Vec::new(),
            tx_busy: 0,
            channel_token: 0,
            joined_before: false,
            link: None,
        }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }
    /// The card's own address.
    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    // ---- Registers ----

    fn modify(&mut self, reg: u32, clear: u32, set: u32) {
        let v = self.hw.read(reg);
        self.hw.write(reg, (v & !clear) | set);
    }
    fn set(&mut self, reg: u32, bits: u32) {
        self.modify(reg, 0, bits);
    }
    fn clear(&mut self, reg: u32, bits: u32) {
        self.modify(reg, bits, 0);
    }
    fn poll_reg(&mut self, reg: u32, mask: u32, want: u32, ms: u64) -> bool {
        let end = self.hw.now_us() + ms * 1000;
        loop {
            if self.hw.read(reg) & mask == want {
                return true;
            }
            if self.hw.now_us() > end {
                return self.hw.read(reg) & mask == want;
            }
            self.hw.delay_us(100);
        }
    }
    /// Chip addresses with no fixed place in BAR 0 are reached through a
    /// movable window. The result is valid until the next call.
    fn window(&mut self, addr: u32) -> u32 {
        self.modify(WINDOW, 0xffff, addr >> 16);
        self.hw.read(WINDOW);
        0x40000 + (addr & 0xffff)
    }

    // ---- Rings ----

    fn desc(&self, r: usize, i: u32, word: usize) -> *mut u32 {
        // SAFETY: descriptors lie inside the DMA memory by construction.
        unsafe { self.mem.virt.add(self.rings[r].desc(i)).cast::<u32>().add(word) }
    }
    fn desc_ctrl(&self, r: usize, i: u32) -> u32 {
        // SAFETY: valid, aligned; the chip may write it at any time.
        unsafe { read_volatile(self.desc(r, i, 1)) }
    }
    fn write_desc(&mut self, r: usize, i: u32, words: [u32; 4]) {
        // The control word goes last: it is what hands the slot over.
        for w in [0, 2, 3, 1] {
            // SAFETY: as in `desc_ctrl`.
            unsafe { write_volatile(self.desc(r, i, w), words[w]) }
        }
    }
    fn buffer_phys(&self, r: usize, i: u32) -> u32 {
        self.mem.phys + self.rings[r].buffer(i) as u32
    }

    fn ring_init(&mut self, r: usize) {
        self.rings[r].next = 0;
        let Ring { reg, n, size, offset, .. } = self.rings[r];
        for i in 0..n {
            let ctrl = if r >= EV { size << 16 } else { DONE };
            let buf = self.buffer_phys(r, i);
            self.write_desc(r, i, [buf, ctrl, 0, 0]);
        }
        self.hw.write(reg + 8, 0);
        self.hw.write(reg + 12, 0);
        self.hw.write(reg + 4, n);
        self.hw.write(reg, self.mem.phys + offset as u32);
    }

    /// Queues one packet made of `head` followed by `body`.
    fn send(&mut self, r: usize, head: &[u8], body: &[u8]) -> bool {
        self.send_part(r, head, body, head.len() + body.len())
    }
    /// The same, but the ring only delivers the first `visible` bytes. The chip
    /// fetches the rest of a data frame by its address.
    fn send_part(&mut self, r: usize, head: &[u8], body: &[u8], visible: usize) -> bool {
        let Ring { reg, n, size, next: i, .. } = self.rings[r];
        let len = head.len() + body.len();
        if len > size as usize {
            return false;
        }
        let end = self.hw.now_us() + 1_000_000;
        while self.desc_ctrl(r, i) & DONE == 0 {
            if self.hw.now_us() > end {
                return false;
            }
        }
        // SAFETY: the slot is ours (DONE is set) and `len` fits in it.
        unsafe {
            let p = self.mem.virt.add(self.rings[r].buffer(i));
            p.copy_from_nonoverlapping(head.as_ptr(), head.len());
            p.add(head.len()).copy_from_nonoverlapping(body.as_ptr(), body.len());
        }
        let buf = self.buffer_phys(r, i);
        fence(Ordering::SeqCst);
        self.write_desc(r, i, [buf, (visible as u32) << 16 | 1 << 30, 0, 0]);
        fence(Ordering::SeqCst);
        self.rings[r].next = (i + 1) % n;
        self.hw.write(reg + 8, self.rings[r].next);
        true
    }

    /// Takes the next received buffer, if any, and returns its slot to the chip.
    fn receive(&mut self, r: usize) -> Option<Vec<u8>> {
        let Ring { reg, n, size, next: i, .. } = self.rings[r];
        let ctrl = self.desc_ctrl(r, i);
        if ctrl & DONE == 0 {
            return None;
        }
        fence(Ordering::SeqCst);
        let len = (ctrl >> 16) & 0x3fff;
        let len = if len > size { 0 } else { len as usize };
        let mut data = vec![0u8; len];
        // SAFETY: the chip is finished with the slot and `len` fits in it.
        unsafe {
            let p = self.mem.virt.add(self.rings[r].buffer(i));
            p.copy_to_nonoverlapping(data.as_mut_ptr(), len);
        }
        fence(Ordering::SeqCst);
        // SAFETY: as in `desc_ctrl`.
        unsafe { write_volatile(self.desc(r, i, 1), size << 16) }
        fence(Ordering::SeqCst);
        self.hw.write(reg + 8, i);
        self.rings[r].next = (i + 1) % n;
        Some(data)
    }

    // ---- Commands to the chip's processor ----

    fn command(&mut self, id: u8, kind: Kind, body: &[u8], wait: bool) -> Result {
        self.seq = (self.seq + 1) & 15;
        if self.seq == 0 {
            self.seq = 1;
        }
        let seq = self.seq;
        let mut h = [0u8; 64];
        let hl = if kind == Kind::Unified { 48 } else { 64 };
        let len = hl + body.len();
        // Command packet, to the processor's queue; long format.
        put32(&mut h, 0, len as u32 | 2 << 23 | 0x20 << 25);
        put32(&mut h, 4, 1 << 31 | 1 << 16);
        put16(&mut h, 32, (len - 32) as u16);
        h[37] = 0xa0;
        h[39] = seq;
        if kind == Kind::Unified {
            put16(&mut h, 34, id as u16);
            h[43] = 7;
        } else {
            put16(&mut h, 34, 1 << 15);
            h[36] = id;
            h[38] = if kind == Kind::Boot { 3 } else { 1 };
            if let Kind::Extended(ext) = kind {
                h[41] = ext;
                h[43] = 1;
            }
        }
        if !self.send(CMD, &h[..hl], body) {
            log!(self, "  command {id:02x}: ring stuck");
            return Err("command not taken");
        }
        if !wait {
            return Ok(());
        }
        let end = self.hw.now_us() + 3_000_000;
        while self.hw.now_us() < end {
            let Some(b) = self.receive(EV) else {
                self.hw.delay_us(20);
                continue;
            };
            let ours = is_event(&b)
                && b[29] == seq
                && b[28] != EVENT_SCAN_DONE
                && b[30] & 4 == 0
                && (kind != Kind::Unified || b[36] == id);
            if !ours {
                self.on_receive(&b);
                continue;
            }
            self.reply = b;
            if kind == Kind::Unified {
                let status = if self.reply.len() >= 44 { le32(&self.reply, 40) } else { 0 };
                if status != 0 {
                    log!(self, "  command {id:02x}: refused ({status:x})");
                    return Err("command refused");
                }
            }
            return Ok(());
        }
        let (sent, got, misc) = (
            self.hw.read(self.rings[CMD].reg + 12),
            self.hw.read(self.rings[EV].reg + 12),
            self.hw.read(MISC),
        );
        log!(
            self,
            "  command {id:02x}: no answer (tx {sent}/{}, events {got}/{}, misc {misc:x})",
            self.rings[CMD].next,
            self.rings[EV].next
        );
        Err("no answer")
    }

    // ---- Firmware ----

    fn patch_semaphore(&mut self, get: bool) -> Result<u8> {
        self.command(0x10, Kind::Boot, &(get as u32).to_le_bytes(), true)?;
        Ok(self.reply[32])
    }
    fn download(&mut self, addr: u32, data: &[u8], mode: u32) -> Result {
        let mut b = [0u8; 12];
        put32(&mut b, 0, addr);
        put32(&mut b, 4, data.len() as u32);
        put32(&mut b, 8, mode);
        let id = if addr == 0x90_0000 { 5 } else { 1 };
        self.command(id, Kind::Boot, &b, true)?;
        for chunk in data.chunks(4096) {
            if !self.send(FW, &[], chunk) {
                log!(self, "  firmware transfer stalled at {addr:x}");
                return Err("firmware transfer stalled");
            }
        }
        Ok(())
    }
    fn send_patch(&mut self) -> Result {
        const BAD: &str = "firmware patch file is damaged";
        let f = self.fw.patch;
        let n = be32(f.get(..96).ok_or(BAD)?, 44) as usize;
        if n == 0 || n >= 16 {
            return Err(BAD);
        }
        for i in 0..n {
            let s = f.get(96 + 64 * i..160 + 64 * i).ok_or(BAD)?;
            let (off, len, info) = (be32(s, 4) as usize, be32(s, 16) as usize, be32(s, 20));
            let data = off.checked_add(len).and_then(|e| f.get(off..e)).ok_or(BAD)?;
            if be32(s, 0) & 0xffff != 2 {
                return Err(BAD);
            }
            let mode = DONE
                | match info >> 24 {
                    _ if info == u32::MAX => 0,
                    1 => 1 | 8 | (info & 3) << 1,
                    2 => 1 | 8 | 64,
                    _ => 0,
                };
            self.download(be32(s, 12), data, mode)?;
        }
        self.command(7, Kind::Boot, &[0; 4], true)?;
        if self.reply[32] != 0 { Err("firmware patch rejected") } else { Ok(()) }
    }
    fn load_patch(&mut self) -> Result {
        match self.patch_semaphore(true)? {
            1 => {
                log!(self, "  patch already loaded");
                return Ok(());
            }
            2 => {}
            other => {
                log!(self, "  patch semaphore refused ({other})");
                return Err("patch semaphore refused");
            }
        }
        let sent = self.send_patch();
        if self.patch_semaphore(false)? != 3 {
            return Err("patch semaphore not released");
        }
        sent
    }
    fn load_ram(&mut self) -> Result {
        const BAD: &str = "main firmware file is damaged";
        let f = self.fw.ram;
        let trailer = f.len().checked_sub(36).ok_or(BAD)?;
        let n = f[trailer + 2] as usize;
        let table = trailer.checked_sub(n * 40).ok_or(BAD)?;
        let (mut at, mut start) = (0usize, 0u32);
        for i in 0..n {
            let g = &f[table + i * 40..table + i * 40 + 40];
            let (addr, len, flags) = (le32(g, 16), le32(g, 20) as usize, g[24] as u32);
            let end = at.checked_add(len).filter(|&e| e <= table).ok_or(BAD)?;
            if flags & 64 == 0 {
                if flags & 32 != 0 {
                    start = addr;
                }
                let mode = DONE
                    | if flags & 1 != 0 { 1 | 8 } else { 0 }
                    | if flags & 16 != 0 { 64 } else { 0 }
                    | flags & 6;
                self.download(addr, &f[at..end], mode)?;
            }
            at = end;
        }
        let mut b = [0u8; 8];
        put32(&mut b, 0, (start != 0) as u32);
        put32(&mut b, 4, start);
        self.command(2, Kind::Boot, &b, true)
    }

    // ---- Bring-up ----

    fn own(&mut self, bit: u32, want: u32) -> bool {
        (0..10).any(|_| {
            self.hw.write(LPCTL, bit);
            self.hw.delay_us(3000);
            self.poll_reg(LPCTL, 4, want, 50)
        })
    }
    fn take_control(&mut self) -> Result {
        if self.own(1, 4) && self.own(2, 0) { Ok(()) } else { Err("chip did not hand over") }
    }
    fn identify(&mut self) -> Result {
        let a = self.window(0x7001_0200);
        let id = self.hw.read(a) & 0xffff;
        let a = self.window(0x7001_0204);
        let rev = self.hw.read(a) & 0xff;
        log!(self, "  chip {id:04x} revision {rev:02x}");
        if id == 0x7902 { Ok(()) } else { Err("not an MT7902") }
    }
    fn reset_radio(&mut self) -> Result {
        let a = self.window(0x1800_0140);
        self.clear(a, 1);
        self.hw.delay_us(50_000);
        self.set(a, 1);
        if self.poll_reg(a, 16, 16, 500) { Ok(()) } else { Err("radio stuck in reset") }
    }
    fn start_dma(&mut self) -> Result {
        self.hw.write(dma(0x204), 0);
        self.hw.write(0x10188, 0xff);
        self.clear(GLO, 1 | 4 | 1 << 15 | 1 << 28 | 1 << 27 | 1 << 21);
        if !self.poll_reg(GLO, 2 | 8, 0, 100) {
            return Err("DMA did not stop");
        }
        self.clear(dma(0x2b0), 1 << 6);
        self.set(DMASHDL, 1 << 28);
        self.clear(dma(0x100), 0x30);
        self.set(dma(0x100), 0x30);
        for r in 0..self.rings.len() {
            self.ring_init(r);
        }
        const PREFETCH: [(u32, u32); 13] = [
            (0x680, 0),
            (0x684, 0x40),
            (0x688, 0x80),
            (0x68c, 0xc0),
            (0x600, 0x100),
            (0x604, 0x140),
            (0x608, 0x180),
            (0x60c, 0x1c0),
            (0x610, 0x200),
            (0x614, 0x240),
            (0x618, 0x280),
            (0x63c, 0x2c0),
            (0x640, 0x300),
        ];
        for (reg, base) in PREFETCH {
            self.hw.write(dma(reg), base << 16 | 4);
        }
        self.hw.write(dma(0x20c), !0);
        self.hw.write(dma(0x2f0), 0);
        self.set(
            GLO,
            1 << 6 | 1 << 12 | 1 << 30 | 1 << 28 | 3 << 4 | 1 << 11 | 1 << 13 | 1 << 15 | 1 << 21,
        );
        self.set(GLO, 1 | 4);
        self.set(DUMMY, 2);
        for r in [EV, RX] {
            let Ring { reg, n, .. } = self.rings[r];
            self.hw.write(reg + 8, n - 1);
        }
        Ok(())
    }
    fn restart_processor(&mut self) -> Result {
        self.hw.write(SWDEF_MODE, 0); // normal operating mode
        let a = self.window(0x1806_0010);
        self.hw.write(a, 2);
        if !self.poll_reg(a, 1, 0, 500) {
            return Err("processor did not restart");
        }
        self.set(0x10194, 1 << 8);
        self.command(4, Kind::Boot, &1u32.to_le_bytes(), false)?;
        if !self.poll_reg(MISC, 7, 1, 1000) {
            log!(self, "  not ready for firmware yet, trying anyway");
        }
        Ok(())
    }
    fn firmware_running(&mut self) -> Result {
        if self.poll_reg(MISC, 3, 3, 1500) { Ok(()) } else { Err("firmware did not start") }
    }
    fn capabilities(&mut self) -> Result {
        self.command(0x8a, Kind::Normal, &[], true)?;
        let r = core::mem::take(&mut self.reply);
        if r.len() < 40 {
            return Err("answer too short");
        }
        let mut found = false;
        let mut o = 40;
        for _ in 0..le16(&r, 36) {
            if o + 8 > r.len() {
                break;
            }
            let (tag, len) = (le32(&r, o), le32(&r, o + 4) as usize);
            let Some(v) = r[o + 8..].get(..len) else { break };
            if tag == 7 && len >= 6 {
                self.mac.copy_from_slice(&v[..6]);
                found = true;
                log!(self, "  chip answered. Wi-Fi address ends in {:02x}:{:02x}", v[4], v[5]);
            }
            if tag == 8 && len >= 12 {
                let yes = |b: u8| if b != 0 { "yes" } else { "no" };
                log!(
                    self,
                    "  radio: {} stream(s), 5 GHz {}, 802.11ax {}",
                    v[4],
                    yes(v[2]),
                    yes(v[11])
                );
            }
            o += 8 + len;
        }
        if found { Ok(()) } else { Err("chip gave no address") }
    }
    fn setup_radio(&mut self) -> Result {
        // Use the calibration data stored in the chip.
        self.command(0xed, Kind::Extended(0x21), &[0, 1, 0, 0], true)?;
        self.modify(0xf004, 0xfff8, 1536);
        self.set(0xf000, 1 << 15);
        // Unlike Linux, keep received frames in their original 802.11 form.
        self.clear(0xf000, 1 << 19);
        for i in 0..20 {
            self.modify(WTBL_UPDATE, 0x3ff, i | 1 << 12);
            if !self.poll_reg(WTBL_UPDATE, 1 << 31, 0, 5) {
                return Err("station table is stuck");
            }
        }
        for band in [0, 0x80000] {
            self.modify(0x210f4 + band, 0x3f, 0x3f);
            self.set(0x210f4 + band, 3 << 17);
            self.set(0x217c4 + band, 1 << 30);
            self.set(0x21780 + band, 1 << 30);
            self.set(0x24804 + band, 3 << 8);
            self.modify(0x21e00 + band, 0xfff8, 1536);
            self.clear(0x21e00 + band, 1 << 23);
            self.modify(0x23408 + band, 3 << 30 | 3 << 24, 3 << 24);
        }
        // RTS threshold.
        let mut b = [0u8; 12];
        b[0] = 1;
        put32(&mut b, 4, 0x92b);
        put32(&mut b, 8, 2);
        self.command(0xed, Kind::Extended(0x3e), &b, true)?;
        // MAC on.
        self.command(0xed, Kind::Extended(0x46), &[1, 0, 0, 0], true)?;
        // Channel list, world-wide rules. Flag 2 means "never transmit first".
        let mut b = [0u8; 12 + 8 * CHANNELS.len()];
        b[..2].copy_from_slice(b"00");
        b[5] = 3;
        b[6] = 3;
        b[8] = CHANNELS_2G as u8;
        b[9] = (CHANNELS.len() - CHANNELS_2G) as u8;
        for (entry, &ch) in b[12..].chunks_exact_mut(8).zip(&CHANNELS) {
            entry[0] = ch;
            entry[4] = 2;
        }
        self.command(0x0f, Kind::Normal, &b, false)?;
        // One antenna, starting on channel 1.
        let mut b = [0u8; 76];
        for i in [0, 1, 3, 4] {
            b[i] = 1;
        }
        self.command(0xed, Kind::Extended(0x4e), &b, true)?;
        // Receive filter.
        let mut b = [0u8; 68];
        b[4] = 1;
        put32(&mut b, 8, 1 << 31);
        self.command(0x0a, Kind::Normal, &b, false)?;
        // One network interface, as a station.
        let mut b = [0u8; 16];
        b[6] = 12;
        b[8] = 1;
        b[10..].copy_from_slice(&self.mac);
        self.command(1, Kind::Unified, &b, true)?;
        let mut b = [0u8; 36];
        b[6] = 32;
        b[8] = 1;
        put32(&mut b, 12, 1 | 1 << 16);
        b[16] = 1;
        self.command(2, Kind::Unified, &b, true)
    }

    fn step(&mut self, name: &str, run: fn(&mut Self) -> Result) -> Result {
        let t = self.hw.now_us();
        log!(self, "- {name}");
        let result = run(self);
        if let Err(e) = result {
            let (a, b, c) = (self.hw.read(LPCTL), self.hw.read(MISC), self.hw.read(GLO));
            log!(self, "  FAILED: {e} (lpctl {a:x} misc {b:x} dma {c:x})");
        } else {
            let ms = (self.hw.now_us() - t) / 1000;
            log!(self, "  ok, {ms} ms");
        }
        result
    }

    /// Resets the chip, loads its firmware and turns the radio on. May be
    /// called again after a failure.
    pub fn start(&mut self) -> Result {
        self.ready = false;
        self.link = None;
        self.joined_before = false;
        self.tx_busy = 0;
        if self.fw.patch.is_empty() || self.fw.ram.is_empty() {
            return Err("this kernel was built without the MT7902 firmware");
        }
        self.step("taking control from firmware", Self::take_control)?;
        self.step("identifying chip", Self::identify)?;
        self.step("resetting radio", Self::reset_radio)?;
        self.step("starting DMA", Self::start_dma)?;
        self.step("restarting chip processor", Self::restart_processor)?;
        self.step("loading firmware patch", Self::load_patch)?;
        self.step("loading main firmware", Self::load_ram)?;
        self.step("waiting for firmware to run", Self::firmware_running)?;
        self.step("asking firmware about itself", Self::capabilities)?;
        self.step("setting up the radio", Self::setup_radio)?;
        self.ready = true;
        Ok(())
    }

    /// Stops the chip from touching memory.
    pub fn stop(&mut self) {
        if self.ready {
            self.leave();
        }
        self.ready = false;
        self.clear(GLO, 1 | 4);
        self.poll_reg(GLO, 2 | 8, 0, 100);
    }

    // ---- Receiving ----

    fn on_receive(&mut self, b: &[u8]) {
        if b.len() < 4 {
            return;
        }
        if is_event(b) {
            match b[28] {
                EVENT_CHANNEL if b[30] & 4 != 0 => self.on_channel_event(b),
                _ if b[30] & 4 != 0 => {}
                EVENT_SCAN_DONE => self.scan_done = true,
                EVENT_BEACONS_LOST => self.on_beacons_lost(),
                _ => {}
            }
            return;
        }
        match le32(b, 0) >> 27 {
            6 => self.on_sent(b),
            2 | 7 | 8 => {
                let Some(rx) = strip(b) else { return };
                match parse_beacon(&rx) {
                    Some(network) => self.add_network(network),
                    None => self.on_frame(&rx),
                }
            }
            _ => {}
        }
    }
    fn add_network(&mut self, mut new: Network) {
        if let Some(old) = self.networks.iter_mut().find(|n| n.bssid == new.bssid) {
            new.dbm = new.dbm.max(old.dbm);
            if new.ssid.is_empty() {
                new.ssid = core::mem::take(&mut old.ssid);
                new.raw_ssid = core::mem::take(&mut old.raw_ssid);
            }
            *old = new;
        } else if self.networks.len() < MAX_NETWORKS {
            self.networks.push(new);
        }
    }

    /// Handles whatever the chip has delivered. Call this now and then, so
    /// that its rings do not fill up.
    pub fn poll(&mut self) {
        if self.ready {
            self.drain();
            self.handle_key_frames();
        }
    }
    /// Empties the receive rings, without sending any commands.
    fn drain(&mut self) {
        for r in [EV, RX] {
            for _ in 0..self.rings[r].n {
                let Some(b) = self.receive(r) else { break };
                self.on_receive(&b);
            }
        }
    }

    /// Listens on every channel, without transmitting, and returns the
    /// networks heard, strongest first. The flag is `false` if the chip did
    /// not report the end of the scan.
    pub fn scan(&mut self) -> Result<(Vec<Network>, bool)> {
        if !self.ready {
            return Err("Wi-Fi is not running");
        }
        self.poll();
        self.networks.clear();
        self.scan_done = false;
        self.scan_seq = (self.scan_seq + 1) & 127;
        let mut b = vec![0u8; 1186];
        b[0] = self.scan_seq;
        b[2] = 0; // passive
        b[3] = 1; // any name
        b[6] = 1 << 5;
        b[7] = 1;
        b[158] = 4; // the channels listed below
        b[159] = 32;
        b[826] = (CHANNELS.len() - 32) as u8;
        for (i, &ch) in CHANNELS.iter().enumerate() {
            let o = if i < 32 { 160 + 2 * i } else { 830 + 2 * (i - 32) };
            b[o] = if i < CHANNELS_2G { 1 } else { 2 };
            b[o + 1] = ch;
        }
        b[1110..1116].fill(0xff);
        self.command(3, Kind::Normal, &b, false)?;
        let end = self.hw.now_us() + 20_000_000;
        while !self.scan_done && self.hw.now_us() < end && !self.hw.cancelled() {
            self.poll();
            self.hw.delay_us(50);
        }
        let mut found = core::mem::take(&mut self.networks);
        found.sort_by_key(|n| -n.dbm);
        Ok((found, self.scan_done))
    }
}

/// A frame from the air, and what the chip said about it.
pub struct Received<'a> {
    frame: &'a [u8],
    channel: u8,
    dbm: i32,
    /// The chip decrypted the frame and removed the encryption header.
    decrypted: bool,
    key_id: u8,
    /// The packet number from the encryption header.
    packet: Option<u64>,
    /// One of several packets that arrived in a single frame.
    aggregate: bool,
}

/// Strips the chip's receive header: a fixed part, then optional groups
/// flagged in word 1.
pub fn strip(b: &[u8]) -> Option<Received<'_>> {
    if b.len() < 24 {
        return None;
    }
    let (d1, d2) = (le32(b, 4), le32(b, 8));
    // Bad checksum, failed decryption or other band; translated, damaged or
    // oversized frames.
    if d1 & (1 << 25 | 1 << 27 | 1 << 28) != 0 || d2 & (1 << 13 | 1 << 23 | 1 << 24) != 0 {
        return None;
    }
    let mut o = 24;
    o += if d1 & 1 << 14 != 0 { 16 } else { 0 };
    let mut packet = None;
    if d1 & 1 << 11 != 0 {
        let p = b.get(o..o + 6)?;
        packet = Some(u64::from_le_bytes([p[0], p[1], p[2], p[3], p[4], p[5], 0, 0]));
        o += 16;
    }
    o += if d1 & 1 << 12 != 0 { 8 } else { 0 };
    let mut dbm = -128;
    let mut signal = |at: usize| -> Option<()> {
        dbm = (*b.get(at)? as i32 - 220) / 2;
        Some(())
    };
    if d1 & 1 << 13 != 0 {
        signal(o + 4)?;
        o += 8;
        if d1 & 1 << 15 != 0 {
            signal(o + 24)?;
            o += 72;
        }
    }
    o += (d2 >> 14 & 3) as usize * 2;
    let end = le16(b, 0) as usize;
    let end = if end > b.len() || end < o { b.len() } else { end };
    Some(Received {
        frame: b.get(o..end)?,
        channel: b[13],
        dbm,
        // A cipher was used, and the chip had the right key for it.
        decrypted: d1 >> 16 & 31 != 0 && d1 & (1 << 23 | 1 << 24) == 0,
        key_id: (d1 >> 21 & 3) as u8,
        packet,
        aggregate: le32(b, 16) & 3 != 0,
    })
}

/// Parses beacons and probe responses.
pub fn parse_beacon(rx: &Received) -> Option<Network> {
    let f = rx.frame;
    if f.len() < 36 || !matches!(f[0], 0x80 | 0x50) {
        return None;
    }
    let mut net = Network {
        bssid: f[16..22].try_into().ok()?,
        channel: rx.channel,
        dbm: rx.dbm,
        security: if f[34] & 16 != 0 { Security::Wep } else { Security::Open },
        ssid: String::new(),
        raw_ssid: Vec::new(),
        rates: Vec::new(),
        rsn: Vec::new(),
        beacon_interval: le16(f, 32),
        dtim: 1,
    };
    let mut rest = &f[36..];
    while let [id, len, tail @ ..] = rest {
        let Some(v) = tail.get(..*len as usize) else { break };
        match (*id, v) {
            // Names are untrusted: keep only printable ASCII. An all-zero
            // name means the network is hidden.
            (0, name) if name.len() <= 32 && name.iter().any(|&c| c != 0) => {
                net.raw_ssid = name.to_vec();
                net.ssid = name
                    .iter()
                    .map(|&c| if (32..127).contains(&c) { c as char } else { '?' })
                    .collect();
            }
            (1 | 50, rates) if net.rates.len() < 32 => net.rates.extend_from_slice(rates),
            (3, [ch]) | (61, [ch, ..]) => net.channel = *ch,
            (5, [_, dtim, ..]) => net.dtim = (*dtim).max(1),
            (221, [0x00, 0x50, 0xf2, 0x01, ..]) if net.security < Security::Wpa => {
                net.security = Security::Wpa;
            }
            (48, rsn) if rsn.len() >= 8 => {
                net.security = parse_rsn(rsn);
                net.rsn = rsn.to_vec();
            }
            _ => {}
        }
        rest = &tail[*len as usize..];
    }
    Some(net)
}

/// Works out the kind of login from the RSN element's key management list.
fn parse_rsn(v: &[u8]) -> Security {
    let (mut psk, mut sae) = (false, false);
    let at = 8 + 4 * le16(v, 6) as usize;
    if let Some([lo, hi, list @ ..]) = v.get(at..) {
        let n = u16::from_le_bytes([*lo, *hi]) as usize;
        for suite in list.chunks_exact(4).take(n) {
            psk |= matches!(suite[3], 2 | 6);
            sae |= matches!(suite[3], 8 | 24);
        }
    }
    match (psk, sae) {
        (true, true) => Security::Wpa2Wpa3,
        (true, false) => Security::Wpa2,
        (false, true) => Security::Wpa3,
        (false, false) => Security::Enterprise,
    }
}
