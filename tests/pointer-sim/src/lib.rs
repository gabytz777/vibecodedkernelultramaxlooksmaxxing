//! Runs the touchpad driver and the report parser in `kernel/src/pointer/` on
//! a normal PC, against a pretend I2C controller and touchpad:
//!
//! ```sh
//! cd tests/pointer-sim && cargo test
//! ```
//!
//! The report descriptors are those of a real Asus E1504FA touchpad and of a
//! cheap USB mouse. The USB driver is tested in QEMU instead.
#![cfg(test)]

extern crate alloc;

#[path = "../../../kernel/src/pointer/hid.rs"]
mod hid;
#[path = "../../../kernel/src/pointer/touchpad.rs"]
mod touchpad;

use hid::*;
use std::collections::VecDeque;
use touchpad::*;

const TOUCHPAD: &str = "
05010902a101850105010901a100050919012902150025017501950281027506
9501810305010930093109381580257f750895038126c0c0050d0905a1018504
0922a102150025010947094295027501810275019502810395017504250f0951
810205011500267f0c7510550e65110930350046f8039501810246bd02269f08
09318102050d150025649503c0550c66011047ffff000027ffff000075109501
095681020954250595017508810205090901150025017501950181020600ff09
2475071500257f9501810209257520150027ffffff7f95018102092675101500
26ff7f95018102060d008502095515002605007508960100b102060d00850609
5915002602007508960100b102850709607501950115002501b1029507b10385
0b0600ff09c5150026ff007508960001b1020600ff09c4150026ff0075089504
850db102c0050d090ea101050d0922a10209521500250a750895018503b102c0
050d0922a1000957095815002501750195028505b1029506b103c0c00600ff09
01a101854209c4150026ff0075089503b102854309c4150026ff0075089503b1
020600ff85410905150026ff007508960001b102c0";
const USB_MOUSE: &str = "
05010902a10185010901a100050919012905150025019505750181029501750381
010501093009311600f826ff07750c9502810609381581257f750895018106c0c0";

fn hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.chars().filter_map(|c| c.to_digit(16)).map(|d| d as u8).collect();
    digits.chunks(2).map(|c| c[0] << 4 | c[1]).collect()
}

/// The controller and the touchpad, with everything the driver does checked.
struct Fake {
    address: u8,
    descriptor_register: u8,
    working_line: bool,
    present: bool,
    clock: u64,
    target: u8,
    enabled: bool,
    aborted: bool,
    stopped: bool,
    started: bool,
    reading: bool,
    written: Vec<u8>,
    answer: VecDeque<u8>,
    fifo: VecDeque<u8>,
    reports: VecDeque<Vec<u8>>,
    awake: bool,
    resets: u32,
}

impl Fake {
    fn new() -> Self {
        Fake {
            address: 0x15,
            descriptor_register: 1,
            working_line: true,
            present: true,
            clock: 0,
            target: 0,
            enabled: false,
            aborted: false,
            stopped: false,
            started: false,
            reading: false,
            written: vec![],
            answer: VecDeque::new(),
            fifo: VecDeque::new(),
            reports: VecDeque::new(),
            awake: false,
            resets: 0,
        }
    }
    fn begin_read(&mut self) {
        self.answer = match self.written[..] {
            [r, 0] if r == self.descriptor_register => {
                let n = hex(TOUCHPAD).len() as u16;
                let words = [30, 0x100, n, 2, 3, 40, 4, 0, 5, 6, 0x093a, 0x200a, 1, 0, 0];
                words.iter().flat_map(|w: &u16| w.to_le_bytes()).collect()
            }
            [2, 0] => hex(TOUCHPAD).into(),
            [_, 0] => vec![0xff; 64].into(),
            [] => {
                let r = self.reports.pop_front().unwrap_or_default();
                [&((if r.is_empty() { 0 } else { r.len() + 2 }) as u16).to_le_bytes()[..], &r].concat().into()
            }
            _ => panic!("read after {:x?}", self.written),
        };
    }
    fn end(&mut self) {
        if !self.reading {
            match self.written[..] {
                [5, 0, 0, 8] => self.awake = true,
                [5, 0, 0, 1] => {
                    assert!(self.awake);
                    self.resets += 1;
                    self.reports.push_back(vec![]);
                }
                _ => panic!("unexpected write {:x?}", self.written),
            }
        }
        self.written.clear();
        self.started = false;
        self.reading = false;
        self.stopped = true;
    }
}

impl Bus for Fake {
    fn read(&mut self, register: u32) -> u32 {
        match register {
            0xfc => 0x4457_0140,
            0x9c => self.enabled as u32,
            0x34 => (self.aborted as u32) << 6 | (self.stopped as u32) << 9,
            0x40 => {
                (self.aborted, self.stopped) = (false, false);
                0
            }
            0x70 => 2,
            0x78 => self.fifo.len() as u32,
            0x10 => self.fifo.pop_front().expect("read from an empty buffer") as u32,
            r => panic!("read of register {r:x}"),
        }
    }
    fn write(&mut self, register: u32, v: u32) {
        match register {
            0x6c => {
                self.enabled = v == 1;
                self.fifo.clear();
                self.written.clear();
                (self.started, self.reading) = (false, false);
            }
            0x00 | 0x04 | 0x1c | 0x20 => {
                assert!(!self.enabled, "must be off to change settings");
                if register == 4 {
                    self.target = v as u8;
                }
            }
            0x30 => {}
            0x10 => {
                assert!(self.enabled);
                if !self.present || self.target != self.address {
                    self.aborted = true;
                    return;
                }
                if v & 1 << 8 != 0 {
                    if !self.reading {
                        assert_eq!(v >> 10 & 1 == 1, self.started, "repeated start");
                        self.reading = true;
                        self.begin_read();
                    }
                    let byte = self.answer.pop_front().unwrap_or(0);
                    self.fifo.push_back(byte);
                    assert!(self.fifo.len() <= 16, "too many bytes at once");
                } else {
                    assert!(!self.reading);
                    self.written.push(v as u8);
                }
                self.started = true;
                if v & 1 << 9 != 0 {
                    self.end();
                }
            }
            r => panic!("write to register {r:x}"),
        }
    }
    fn now_us(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }
    fn has_report(&mut self) -> bool {
        self.working_line && !self.reports.is_empty()
    }
}

#[test]
fn understands_real_descriptors() {
    let t = MouseLayout::parse(&hex(TOUCHPAD)).unwrap();
    assert_eq!((t.id, t.x, t.y), (Some(1), Field { at: 16, bits: 8 }, Field { at: 24, bits: 8 }));
    let m = MouseLayout::parse(&hex(USB_MOUSE)).unwrap();
    // 12-bit movements, side by side.
    assert_eq!((m.id, m.x, m.y), (Some(1), Field { at: 16, bits: 12 }, Field { at: 28, bits: 12 }));
    let got = m.decode(&[1, 0b10, 0xfe, 0x5f, 0x00, 0]).unwrap();
    assert_eq!(got, Movement { dx: -2, dy: 5, left: false, right: true });
    assert!(m.decode(&[2, 0, 0, 0, 0, 0]).is_none() && m.decode(&[1, 0]).is_none());
    // The example mouse in the HID specification, without report numbers.
    let simple = hex("05010902a1010901a10005091901290315002501950375018102950175058101\
                      0501093009311581257f750895028106c0c0");
    let s = MouseLayout::parse(&simple).unwrap();
    assert_eq!(s.decode(&[1, 0xff, 3]).unwrap(), Movement { dx: -1, dy: 3, left: true, right: false });
    // A keyboard is no mouse.
    assert!(MouseLayout::parse(&hex("05010906a101050719e029e71500250175019508 8102c0")).is_none());
}

#[test]
fn moves_the_cursor() {
    for (address, register, line) in [(0x15, 1, true), (0x2c, 0x20, true), (0x5a, 1, false)] {
        let mut f = Fake::new();
        (f.address, f.descriptor_register, f.working_line) = (address, register, line);
        let mut t = Touchpad::new(f).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.address(), t.id, t.line_works()), (address, (0x093a, 0x200a), line));
        assert_eq!(t.bus.resets, 1);
        assert_eq!(t.poll(), None);
        t.bus.reports.push_back(vec![1, 1, 0xfb, 7, 0]);
        t.bus.reports.push_back(vec![4, 9, 9, 9, 9, 9]); // another kind: skipped
        t.bus.reports.push_back(vec![1, 0, 1, 0, 0]);
        assert_eq!(t.poll(), Some(Movement { dx: -5, dy: 7, left: true, right: false }));
        assert_eq!(t.poll(), Some(Movement { dx: 1, dy: 0, left: false, right: false }));
        assert_eq!(t.poll(), None);
    }
}

#[test]
fn gives_up_when_nothing_answers() {
    let mut f = Fake::new();
    f.present = false;
    assert!(Touchpad::new(f).err().unwrap().contains("nothing"));
}

#[test]
fn survives_damaged_descriptors() {
    let mut seed = 1u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..200_000 {
        let mut d = hex(if below(2) == 0 { TOUCHPAD } else { USB_MOUSE });
        for _ in 0..1 + below(6) {
            let i = below(d.len());
            d[i] = below(256) as u8;
        }
        d.truncate(1 + below(d.len()));
        if let Some(m) = MouseLayout::parse(&d) {
            m.decode(&[1, 2, 3, 4, 5]);
        }
    }
}
