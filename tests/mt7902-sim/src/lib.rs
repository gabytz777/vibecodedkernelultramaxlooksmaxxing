//! Runs `kernel/src/mt7902/driver.rs` against a pretend MT7902 on a normal PC:
//!
//! ```sh
//! cd tests/mt7902-sim && cargo test
//! ```
//!
//! The chip checks ring handling, command headers and every firmware byte, and
//! answers the way the Linux driver expects. Set `MT7902_FW` to a directory
//! with `patch.bin` and `ram.bin` to use the real firmware instead of made-up
//! files, and `MT7902_TRACE` to a file to record what the driver sends.
#![cfg(test)]

extern crate alloc;

#[path = "../../../kernel/src/mt7902/driver.rs"]
mod driver;
#[path = "../../../kernel/src/mt7902/dhcp.rs"]
mod dhcp;

mod ap;

use driver::*;
use std::collections::HashMap;
use std::fmt::{Arguments, Write};

const DONE: u32 = 1 << 31;
const DMA_BASE: u32 = 0x1000_0000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Normal,
    PatchAlreadyLoaded,
    FirmwareNeverStarts,
    TransferStalls,
    NoAnswers,
    RefusesSetup,
    SilentScan,
}

/// A piece of firmware the chip should receive: address, mode, contents.
type Region = (u32, u32, Vec<u8>);

struct Chip {
    mode: Mode,
    mem: *mut u8,
    regs: HashMap<u32, u32>,
    reset: u32,
    clock: u64,
    events: u32,
    frames: u32,
    semaphore: bool,
    started: bool,
    want: Vec<Region>,
    received: Vec<Region>,
    /// The download in progress, with its announced length.
    download: Option<(Region, usize)>,
    interface: Vec<u8>,
    log: String,
    trace: Option<String>,
    last_write: u32,
    /// An access point in range, for the joining tests.
    ap: Option<ap::Ap>,
    random: u8,
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

impl Chip {
    fn reg(&self, a: u32) -> u32 {
        self.regs.get(&a).copied().unwrap_or(0)
    }
    fn at(&self, phys: u32, len: u32) -> *mut u8 {
        let o = phys.checked_sub(DMA_BASE).expect("address outside DMA memory");
        assert!((o + len) as usize <= DMA_PAGES * 4096, "address outside DMA memory");
        unsafe { self.mem.add(o as usize) }
    }
    fn desc(&self, ring: u32, i: u32) -> *mut [u32; 4] {
        assert!(i < self.reg(ring + 4));
        self.at(self.reg(ring) + i * 16, 16).cast()
    }
    /// Puts a packet in a receive ring (0xd4500 events, 0xd4520 frames).
    fn deliver(&mut self, ring: u32, data: &[u8]) {
        let events = ring == 0xd4500;
        let i = if events { self.events } else { self.frames };
        assert_ne!(i, self.reg(ring + 8), "{ring:x}: ring is full");
        let d = self.desc(ring, i);
        unsafe {
            assert_eq!((*d)[1], 2048 << 16, "slot was not handed back properly");
            let buf = self.at((*d)[0], 2048);
            buf.copy_from_nonoverlapping(data.as_ptr(), data.len());
            (*d)[1] = DONE | 1 << 30 | (data.len() as u32) << 16;
        }
        let next = (i + 1) % self.reg(ring + 4);
        self.regs.insert(ring + 12, next);
        *(if events { &mut self.events } else { &mut self.frames }) = next;
    }
    /// `body` starts at offset 32 of the event.
    fn answer(&mut self, seq: u8, body: &[u8]) {
        let mut b = vec![0u8; 36.max(32 + body.len())];
        let n = b.len() as u32;
        b[..4].copy_from_slice(&(7 << 27 | n).to_le_bytes());
        b[29] = seq;
        b[32..32 + body.len()].copy_from_slice(body);
        self.deliver(0xd4500, &b);
    }
    fn finish_download(&mut self) {
        if let Some((region, len)) = self.download.take() {
            if self.mode != Mode::TransferStalls {
                assert_eq!(region.2.len(), len);
                self.received.push(region);
            }
        }
    }

    fn on_command(&mut self, b: &[u8]) {
        let unified = b[43] == 7;
        let head = if unified { 48 } else { 64 };
        let (id, seq, body) = (if unified { b[34] } else { b[36] }, b[39], &b[head..]);
        assert_eq!(le32(b, 0), b.len() as u32 | 2 << 23 | 0x20 << 25);
        assert_eq!(le32(b, 4), 0x8001_0000);
        assert_eq!(le32(b, 32) & 0xffff, b.len() as u32 - 32);
        assert_eq!(b[37], 0xa0);
        assert!((1..=15).contains(&seq));
        let normal = b[38] == 1 && !unified;
        if let Some(t) = &mut self.trace {
            let kind = if unified { 2 } else { normal as u8 };
            write!(t, "C {id:02x} {kind} {:02x} ", if unified { 0 } else { b[41] }).unwrap();
            for (i, v) in b.iter().enumerate() {
                write!(t, "{:02x}", if i == 39 { 0 } else { *v }).unwrap();
            }
            t.push('\n');
        }
        self.finish_download();
        if self.mode == Mode::NoAnswers {
            return;
        }
        assert!(self.started || !(unified || normal), "command {id:02x} before firmware");
        match id {
            _ if unified && self.joining(id) => {
                if self.on_join_command(id, body) {
                    self.answer(seq, &[0, 0, 0, 0, id, 0, 0, 0, 0, 0, 0, 0]);
                }
            }
            _ if unified => {
                if id == 1 {
                    self.interface = body[10..16].to_vec();
                }
                let refused = (self.mode == Mode::RefusesSetup) as u8;
                self.answer(seq, &[0, 0, 0, 0, id, 0, 0, 0, refused, 0, 0, 0]);
            }
            0xed => self.answer(seq, &[0; 8]),
            0x1d => assert_eq!(body.len(), 44),
            0x0f | 0x0a => {}
            3 => {
                assert_eq!((body.len(), body[2], body[5]), (1186, 0, 0), "scan must be passive");
                if self.mode != Mode::SilentScan {
                    self.air();
                    if let Some(ap) = &self.ap {
                        let b = ap.hears_scan();
                        self.deliver(0xd4520, &b);
                    }
                }
            }
            0x8a => {
                let mut r = vec![0u8; 42];
                r[4] = 2;
                r[8] = 7;
                r[12] = 6;
                r[16..22].copy_from_slice(&[2, 0, 0, 0, 0xab, 0xcd]);
                r[22] = 8;
                r[26] = 12;
                r[32] = 1;
                r[34] = 1;
                r[41] = 1;
                self.answer((seq + 3) & 15, &r[..8]); // unrelated: must be skipped
                self.answer(seq, &r);
            }
            4 => {
                assert_eq!(le32(body, 0), 1);
                self.regs.insert(0xe00f0, 1);
            }
            0x10 => {
                let get = le32(body, 0) == 1;
                assert_eq!(self.semaphore, !get);
                self.semaphore = get;
                let loaded = self.mode == Mode::PatchAlreadyLoaded;
                if loaded {
                    self.semaphore = false;
                }
                self.answer(seq, &[if !get { 3 } else if loaded { 1 } else { 2 }]);
            }
            1 | 5 => {
                assert_eq!(id == 5, le32(body, 0) == 0x90_0000);
                assert_eq!(id == 5, self.semaphore);
                let region = (le32(body, 0), le32(body, 8), Vec::new());
                self.download = Some((region, le32(body, 4) as usize));
                self.answer(seq, &[0]);
            }
            7 => {
                assert!(self.semaphore);
                self.answer(seq, &[0]);
            }
            2 => {
                let skip = (self.mode == Mode::PatchAlreadyLoaded) as usize;
                assert!(self.received == self.want[skip..], "firmware arrived damaged");
                assert_eq!(le32(body, 0), 1);
                assert_ne!(le32(body, 4), 0);
                self.started = true;
                let up = if self.mode == Mode::FirmwareNeverStarts { 1 } else { 3 };
                self.regs.insert(0xe00f0, up);
                self.answer(seq, &[0]);
            }
            _ => panic!("unknown command {id:02x}"),
        }
    }

    /// What the radio hears during a scan.
    fn air(&mut self) {
        let frame = 2 << 27;
        self.deliver(0xd4520, &beacon(8, 0, frame, 36, -50, 1, b"alpha", &rsn(&[2])));
        self.deliver(0xd4520, &beacon(8 | 32 | 2 | 4 | 16, 1, frame, 6, -71, 2, b"beta", &rsn(&[8])));
        // A frame that arrives through the event ring.
        self.deliver(0xd4500, &beacon(8 | 4, 0, 7 << 27 | 1 << 16, 11, -40, 3, b"gamma", &[]));
        // Heard again, weaker.
        self.deliver(0xd4520, &beacon(8, 0, frame, 36, -62, 1, b"alpha", &rsn(&[2])));
        self.deliver(0xd4520, &beacon(8, 0, frame, 149, -80, 4, b"", &rsn(&[1])));
        self.deliver(0xd4520, &beacon(8, 0, frame, 40, -85, 5, b"both\x1b[2J", &rsn(&[2, 8])));
        let mut done = [0u8; 200];
        done[..4].copy_from_slice(&(7u32 << 27 | 200).to_le_bytes());
        done[28] = 0x0d;
        self.deliver(0xd4500, &done);
    }
}

impl Hw for Chip {
    fn read(&mut self, a: u32) -> u32 {
        assert!(a < 0x10_0000 && a & 3 == 0);
        if (0x40000..0x50000).contains(&a) {
            return match self.reg(0xfe24c) << 16 | a & 0xffff {
                0x7001_0200 => 0x7902,
                0x7001_0204 => 0x8a00,
                0x1800_0140 => self.reset | (self.reset & 1) << 4,
                0x1806_0010 => 0,
                other => panic!("read of unknown address {other:x}"),
            };
        }
        self.reg(a)
    }
    fn write(&mut self, a: u32, v: u32) {
        assert!(a < 0x10_0000 && a & 3 == 0);
        match a {
            0x40000..0x50000 => {
                if self.reg(0xfe24c) & 0xffff == 0x1800 {
                    self.reset = v;
                }
                return;
            }
            0xe0010 => {
                self.regs.insert(a, if v == 1 { 4 } else { 0 });
                return;
            }
            0xd420c => return,
            _ => {}
        }
        if !(0xd4000..0xd8000).contains(&a) && a != 0xfe24c && a != self.last_write {
            if let Some(t) = &mut self.trace {
                writeln!(t, "R {a:x}").unwrap();
            }
        }
        self.last_write = a;
        let old = self.regs.insert(a, v).unwrap_or(0);
        if ![0xd4308, 0xd43f8, 0xd4408].contains(&a) {
            return;
        }
        if self.reg(0xd4208) & 1 == 0 {
            assert_eq!(v, 0);
            return;
        }
        let ring = a - 8;
        let mut i = old;
        while i != v {
            if self.mode == Mode::TransferStalls && ring == 0xd4400 {
                return;
            }
            let d = self.desc(ring, i);
            let [buf, ctrl, ..] = unsafe { *d };
            assert!(ctrl & DONE == 0 && ctrl & 1 << 30 != 0);
            let len = ctrl >> 16 & 0x3fff;
            let data = unsafe { std::slice::from_raw_parts(self.at(buf, len), len as usize) };
            if ring == 0xd43f0 {
                self.on_command(&data.to_vec());
            } else if ring == 0xd4300 {
                self.on_transmit(&data.to_vec());
            } else {
                let (region, want) = self.download.as_mut().expect("firmware not announced");
                region.2.extend_from_slice(data);
                assert!(region.2.len() <= *want);
            }
            unsafe { (*d)[1] |= DONE }
            i = (i + 1) % self.reg(ring + 4);
            self.regs.insert(ring + 12, i);
        }
    }
    fn now_us(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }
    fn delay_us(&mut self, us: u64) {
        self.clock += us;
        self.run_air();
    }
    fn random(&mut self, out: &mut [u8]) {
        self.random += 1;
        out.fill(self.random);
    }
    fn cancelled(&mut self) -> bool {
        false
    }
    fn log(&mut self, line: Arguments) {
        writeln!(self.log, "{line}").unwrap();
    }
}

/// A beacon behind the chip's receive header. `groups` bits 1..=5 choose the
/// header's optional parts.
#[allow(clippy::too_many_arguments)]
fn beacon(groups: u32, pad: u32, kind: u32, ch: u8, dbm: i32, id: u8, ssid: &[u8], extra: &[u8]) -> Vec<u8> {
    let rcpi = (dbm * 2 + 220) as u8;
    let mut b = vec![0u8; 24];
    b[4..8].copy_from_slice(&((groups & 62) << 10).to_le_bytes());
    b[8..12].copy_from_slice(&(pad << 14).to_le_bytes());
    b[13] = ch;
    let mut skip = |n: usize| {
        b.resize(b.len() + n, 0);
        b.len() - n
    };
    if groups & 16 != 0 {
        skip(16);
    }
    if groups & 2 != 0 {
        skip(16);
    }
    if groups & 4 != 0 {
        skip(8);
    }
    if groups & 8 != 0 {
        let o = skip(8);
        let g5 = (groups & 32 != 0).then(|| skip(72));
        b[o + 4] = if g5.is_some() { 9 } else { rcpi };
        if let Some(o) = g5 {
            b[o + 24] = rcpi;
        }
    }
    b.resize(b.len() + pad as usize * 2, 0);
    let mut f = vec![0u8; 36];
    f[0] = 0x80;
    f[4..10].fill(255);
    f[10..22].fill(id);
    f[34] = if extra.is_empty() { 0 } else { 16 };
    f.extend_from_slice(&[0, ssid.len() as u8]);
    f.extend_from_slice(ssid);
    f.extend_from_slice(extra);
    b.extend_from_slice(&f);
    let head = kind | b.len() as u32;
    b[..4].copy_from_slice(&head.to_le_bytes());
    b
}
fn rsn(akms: &[u8]) -> Vec<u8> {
    let mut v = b"\x01\0\0\x0f\xac\x04\x01\0\0\x0f\xac\x04".to_vec();
    v.extend_from_slice(&[akms.len() as u8, 0]);
    for a in akms {
        v.extend_from_slice(&[0, 0x0f, 0xac, *a]);
    }
    v.extend_from_slice(&[0, 0]);
    [vec![48, v.len() as u8], v].concat()
}

/// Made-up firmware files in MediaTek's format.
fn made_up_firmware() -> (Vec<u8>, Vec<u8>) {
    let noise = |n: usize, k: usize| (0..n).map(|i| (i * k >> 3) as u8).collect::<Vec<_>>();
    let mut patch = vec![0u8; 160];
    patch[47] = 1;
    let mut put = |o: usize, v: u32| patch[o..o + 4].copy_from_slice(&v.to_be_bytes());
    put(96, 2);
    put(100, 160);
    put(108, 0x90_0000);
    put(112, 9001);
    put(116, 1 << 24 | 2);
    patch.extend(noise(9001, 7));
    // Region 1 is marked "not for download" and must be skipped.
    let parts = [(0x91_8400u32, 70_000usize, 1u8 | 32), (0x1234, 100, 64), (0x40_0000, 4096, 16 | 4)];
    let mut ram: Vec<u8> = parts.iter().flat_map(|p| noise(p.1, 13)).collect();
    for (addr, len, flags) in parts {
        let mut g = [0u8; 40];
        g[16..20].copy_from_slice(&addr.to_le_bytes());
        g[20..24].copy_from_slice(&(len as u32).to_le_bytes());
        g[24] = flags;
        ram.extend(g);
    }
    let mut trailer = [0u8; 36];
    trailer[2] = parts.len() as u8;
    ram.extend(trailer);
    (patch, ram)
}

/// A second, separately written reading of the firmware files.
fn expected_regions(patch: &[u8], ram: &[u8]) -> Vec<Region> {
    let be = |o: usize| u32::from_be_bytes(patch[o..o + 4].try_into().unwrap());
    let (off, addr, len, info) = (be(100) as usize, be(108), be(112) as usize, be(116));
    assert_eq!((be(44), info >> 24), (1, 1));
    let mut all = vec![(addr, 0x8000_0009 | (info & 3) << 1, patch[off..off + len].to_vec())];
    let n = ram[ram.len() - 34] as usize;
    let mut at = 0;
    for g in ram[ram.len() - 36 - n * 40..].chunks_exact(40).take(n) {
        let (addr, len, f) = (le32(g, 16), le32(g, 20) as usize, g[24] as u32);
        if f & 0x40 == 0 {
            let mode = DONE + (f & 1) * 9 + (f >> 4 & 1) * 0x40 + (f & 6);
            all.push((addr, mode, ram[at..at + len].to_vec()));
        }
        at += len;
    }
    all
}

fn new(mode: Mode) -> Mt7902<Chip> {
    let (patch, ram) = match std::env::var("MT7902_FW") {
        Ok(d) => (std::fs::read(format!("{d}/patch.bin")).unwrap(), std::fs::read(format!("{d}/ram.bin")).unwrap()),
        Err(_) => made_up_firmware(),
    };
    let want = expected_regions(&patch, &ram);
    with_files(mode, patch, ram, want)
}
fn with_files(mode: Mode, patch: Vec<u8>, ram: Vec<u8>, want: Vec<Region>) -> Mt7902<Chip> {
    let mem = vec![[0u128; 256]; DMA_PAGES].leak().as_mut_ptr().cast::<u8>();
    let chip = Chip {
        mode,
        mem,
        regs: HashMap::new(),
        reset: 0,
        clock: 0,
        events: 0,
        frames: 0,
        semaphore: false,
        started: false,
        want,
        received: Vec::new(),
        download: None,
        interface: Vec::new(),
        log: String::new(),
        trace: None,
        last_write: 0,
        ap: None,
        random: 0,
    };
    let fw = Firmware { patch: patch.leak(), ram: ram.leak() };
    Mt7902::new(chip, Dma { virt: mem, phys: DMA_BASE }, fw)
}

fn check_scan(d: &mut Mt7902<Chip>) {
    let (found, finished) = d.scan().unwrap();
    assert!(finished);
    let got: Vec<_> = found.iter().map(|n| (n.ssid.as_str(), n.dbm, n.channel, n.security)).collect();
    let want = [
        ("gamma", -40, 11, Security::Open),
        ("alpha", -50, 36, Security::Wpa2),
        ("beta", -71, 6, Security::Wpa3),
        ("", -80, 149, Security::Enterprise),
        ("both?[2J", -85, 40, Security::Wpa2Wpa3), // control characters removed
    ];
    assert_eq!(got, want);
    assert_eq!(found[4].security.name(), "WPA2/WPA3");
}

#[test]
fn starts_and_scans() {
    let mut d = new(Mode::Normal);
    assert_eq!(d.scan().unwrap_err(), "Wi-Fi is not running");
    d.hw.trace = Some(String::new());
    d.start().unwrap_or_else(|e| panic!("{e}\n{}", d.hw.log));
    assert_eq!(d.mac(), [2, 0, 0, 0, 0xab, 0xcd]);
    assert_eq!(d.hw.interface, d.mac());
    check_scan(&mut d);
    if let (Ok(path), Some(t)) = (std::env::var("MT7902_TRACE"), d.hw.trace.take()) {
        std::fs::write(path, t).unwrap();
    }
    // Go around every ring many times.
    for _ in 0..200 {
        check_scan(&mut d);
    }
    d.stop();
    assert!(!d.ready() && d.hw.reg(0xd4208) & 5 == 0);
}

#[test]
fn skips_a_patch_that_is_already_loaded() {
    let mut d = new(Mode::PatchAlreadyLoaded);
    d.start().unwrap();
    check_scan(&mut d);
}

#[test]
fn reports_failures_without_hanging() {
    for (mode, error) in [
        (Mode::FirmwareNeverStarts, "firmware did not start"),
        (Mode::TransferStalls, "firmware transfer stalled"),
        (Mode::NoAnswers, "no answer"),
        (Mode::RefusesSetup, "command refused"),
    ] {
        let mut d = new(mode);
        assert_eq!(d.start(), Err(error), "{mode:?}");
        assert!(!d.ready());
        assert!(d.hw.log.contains("FAILED"));
    }
}

#[test]
fn silent_scan_times_out() {
    let mut d = new(Mode::SilentScan);
    d.start().unwrap();
    let (found, finished) = d.scan().unwrap();
    assert!(found.is_empty() && !finished);
}

/// A small, repeatable random number generator.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[test]
fn survives_damaged_frames() {
    let mut r = Rng(1);
    for _ in 0..300_000 {
        let extra = rsn(&[2, 8]);
        let mut b = beacon(r.below(64) as u32, r.below(4) as u32, 2 << 27, 1, -50, 9, b"x", &extra);
        for _ in 0..r.below(8) {
            let i = r.below(b.len());
            b[i] = r.below(256) as u8;
        }
        if r.below(2) == 0 {
            b.truncate(r.below(b.len() + 1));
        }
        if let Some(rx) = strip(&b) {
            parse_beacon(&rx);
        }
    }
}

#[test]
fn survives_damaged_firmware_files() {
    let mut r = Rng(2);
    assert!(with_files(Mode::Normal, vec![], vec![], vec![]).start().is_err());
    for _ in 0..300 {
        let (mut patch, mut ram) = made_up_firmware();
        let (n, m) = (r.below(patch.len()), r.below(ram.len()));
        match r.below(4) {
            0 => patch.truncate(n),
            1 => ram.truncate(m),
            2 => patch[r.below(160)] ^= 1 << r.below(8),
            _ => {
                let i = ram.len() - 1 - r.below(156);
                ram[i] ^= 1 << r.below(8);
            }
        }
        // The chip rejects the result; only the driver's own checks matter.
        let mut d = with_files(Mode::Normal, patch, ram, vec![]);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| d.start().is_err()));
        if let Err(e) = outcome {
            let text = e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string()));
            let text = text.unwrap_or_default();
            assert!(text.contains("arrived damaged") || text.contains("left") || text.contains("announced"), "driver panicked: {text}");
        }
    }
}
