//! A pretend WPA2 access point with a DHCP server, and tests that join it.
//!
//! Its cryptography comes from published crates, not from the kernel's own
//! code, so that a mistake there cannot hide itself.

use super::dhcp::{self, Lease};
use super::driver::wpa;
use super::*;
use aes::cipher::{BlockEncrypt, KeyInit};
use hmac::Mac;
use std::collections::VecDeque;

type HmacSha1 = hmac::Hmac<sha1::Sha1>;

const BSSID: [u8; 6] = [1 << 1, 0x10, 0x20, 0x30, 0x40, 0x50];
const ROUTER: [u8; 6] = [6, 7, 8, 9, 10, 12];
const CARD: [u8; 6] = [2, 0, 0, 0, 0xab, 0xcd];
const PASSWORD: &str = "correct horse";
const LLC: [u8; 6] = [0xaa, 0xaa, 3, 0, 0, 0];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Quirk {
    None,
    /// Loses the first message 4, so message 3 is sent again.
    LosesLastMessage,
    ForgedBeacon,
    NeverAuthenticates,
    RefusesAssociation,
    HangsUpOnWrongPassword,
    NoDhcp,
}

pub struct Ap {
    quirk: Quirk,
    channel: u8,
    akms: Vec<u8>,
    master: [u8; 32],
    anonce: [u8; 32],
    snonce: Vec<u8>,
    replay: u64,
    group: ([u8; 16], u8),
    packet: u64,
    group_packet: u64,
    tries: u32,
    lost: bool,
    /// Message 4 arrived: the access point uses its keys.
    pub keyed: bool,
    /// The key it encrypts with, until the next message 4.
    current: Vec<u8>,
    pub group_replies: u32,
    /// Things that will reach the card: time, ring, contents.
    queue: VecDeque<(u64, u32, Vec<u8>)>,
    on_channel: bool,
    unfinished: Vec<u16>,
    /// Keys in the chip: entry, key number, key.
    pub installed: Vec<(u8, u8, Vec<u8>)>,
    states: Vec<(u8, u8)>,
    network_set: bool,
    pub goodbye: bool,
    pub got: Vec<Vec<u8>>,
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    let mut h = <HmacSha1 as Mac>::new_from_slice(key).unwrap();
    parts.iter().for_each(|p| h.update(p));
    h.finalize().into_bytes().into()
}
fn prf(master: &[u8], a: &[u8; 6], s: &[u8; 6], an: &[u8], sn: &[u8]) -> Vec<u8> {
    let mut data = b"Pairwise key expansion\0".to_vec();
    data.extend(a.min(s));
    data.extend(a.max(s));
    data.extend(an.min(sn));
    data.extend(an.max(sn));
    (0..3u8).flat_map(|i| hmac(master, &[&data, &[i]])).take(48).collect()
}
fn wrap(kek: &[u8], plain: &[u8]) -> Vec<u8> {
    let aes = aes::Aes128::new_from_slice(kek).unwrap();
    let mut p = plain.to_vec();
    if p.len() < 16 || p.len() % 8 != 0 {
        p.push(0xdd);
        while p.len() < 16 || p.len() % 8 != 0 {
            p.push(0);
        }
    }
    let n = p.len() / 8;
    let mut a = [0xa6u8; 8];
    for j in 0..6 {
        for i in 0..n {
            let mut b = [a, p[i * 8..i * 8 + 8].try_into().unwrap()].concat();
            aes.encrypt_block(aes::Block::from_mut_slice(&mut b));
            a = (u64::from_be_bytes(b[..8].try_into().unwrap()) ^ (n * j + i + 1) as u64).to_be_bytes();
            p[i * 8..i * 8 + 8].copy_from_slice(&b[8..]);
        }
    }
    [a.to_vec(), p].concat()
}

impl Ap {
    fn new(channel: u8, akms: &[u8], quirk: Quirk) -> Ap {
        let mut master = [0; 32];
        pbkdf2::pbkdf2::<HmacSha1>(PASSWORD.as_bytes(), b"home net", 4096, &mut master).unwrap();
        Ap {
            quirk,
            channel,
            akms: akms.to_vec(),
            master,
            anonce: [0x5a; 32],
            snonce: vec![],
            replay: 0,
            group: ([0x77; 16], 1),
            packet: 0,
            group_packet: 40,
            tries: 0,
            lost: false,
            keyed: false,
            current: vec![],
            group_replies: 0,
            queue: VecDeque::new(),
            on_channel: false,
            unfinished: vec![],
            installed: vec![],
            states: vec![],
            network_set: false,
            goodbye: false,
            got: vec![],
        }
    }
    pub fn hears_scan(&self) -> Vec<u8> {
        let mut extra = if self.channel > 14 {
            vec![1, 8, 0x8c, 18, 0x98, 36, 0xb0, 72, 96, 108]
        } else {
            vec![1, 8, 0x82, 0x84, 0x8b, 0x96, 12, 18, 24, 36, 50, 4, 48, 72, 96, 108]
        };
        extra.extend([5, 4, 0, 3, 0, 0]);
        let mut r = rsn(&self.akms);
        if self.quirk == Quirk::ForgedBeacon {
            // Someone on the way changed the capabilities.
            *r.last_mut().unwrap() ^= 1;
        }
        extra.extend(r);
        let mut b = beacon(8, 0, 2 << 27, self.channel, -48, 0, b"home net", &extra);
        b[32 + 10..32 + 16].copy_from_slice(&BSSID);
        b[32 + 16..32 + 22].copy_from_slice(&BSSID);
        b[32 + 32] = 100;
        b
    }
    fn keys(&self) -> Vec<u8> {
        prf(&self.master, &BSSID, &CARD, &self.anonce, &self.snonce)
    }
    fn send(&mut self, at: u64, frame: Vec<u8>, cipher: Option<(u8, u64)>) {
        let mut b = vec![0u8; 24];
        let mut d1 = 0;
        if let Some((id, packet)) = cipher {
            d1 = 1 << 11 | 4 << 16 | (id as u32) << 21;
            b.extend(&packet.to_le_bytes());
            b.extend([0; 8]);
        }
        b[4..8].copy_from_slice(&u32::to_le_bytes(d1));
        b[13] = self.channel;
        b.extend(frame);
        let head = 2 << 27 | b.len() as u32;
        b[..4].copy_from_slice(&head.to_le_bytes());
        self.queue.push_back((at, 0xd4520, b));
    }
    fn management(&mut self, at: u64, kind: u8, body: &[u8]) {
        let f = [&[kind, 0, 0, 0][..], &CARD, &BSSID, &BSSID, &[0x10, 0], body].concat();
        self.send(at, f, None);
    }
    /// `rest` is the Ethernet type and what follows.
    pub fn data(&mut self, at: u64, to: [u8; 6], from: [u8; 6], rest: &[u8], encrypted: bool) {
        let head = [8, 2 | (encrypted as u8) << 6, 0, 0];
        let f = [&head[..], &to, &BSSID, &from, &[0x20, 0], &LLC, rest].concat();
        let cipher = encrypted.then(|| {
            if to[0] & 1 != 0 {
                self.group_packet += 1;
                (self.group.1, self.group_packet)
            } else {
                self.packet += 1;
                (0, self.packet)
            }
        });
        self.send(at, f, cipher);
    }
    fn key_message(&mut self, at: u64, info: u16, plain: &[u8], encrypted: bool) {
        self.replay += 1;
        let protected = info & 1 << 8 != 0;
        let keys = if protected { self.keys() } else { vec![0; 48] };
        let data = if protected { wrap(&keys[16..32], plain) } else { vec![] };
        let mut f = vec![2, 3, 0, 0, 2];
        f[2..4].copy_from_slice(&(95 + data.len() as u16).to_be_bytes());
        f.extend((info | 2).to_be_bytes());
        f.extend([0, 16]);
        f.extend(self.replay.to_be_bytes());
        f.extend(if info & 8 != 0 { self.anonce } else { [0; 32] });
        f.extend([0; 16]);
        f.extend(&self.group_packet.to_le_bytes());
        f.extend([0; 24]);
        f.extend((data.len() as u16).to_be_bytes());
        f.extend(data);
        if protected {
            let mic = hmac(&keys[..16], &[&f]);
            f[81..97].copy_from_slice(&mic[..16]);
        }
        self.data(at, CARD, BSSID, &[&[0x88, 0x8e][..], &f].concat(), encrypted);
    }
    fn message_1(&mut self, at: u64, encrypted: bool) {
        self.tries += 1;
        self.key_message(at, 0x88, &[], encrypted);
    }
    fn group_element(&self) -> Vec<u8> {
        [&[0xdd, 22, 0, 0x0f, 0xac, 1, self.group.1, 0][..], &self.group.0].concat()
    }
    fn message_3(&mut self, at: u64, encrypted: bool) {
        let plain = [rsn(&self.akms), self.group_element()].concat();
        self.key_message(at, 0x13c8, &plain, encrypted);
    }
    pub fn change_group_key(&mut self, at: u64) {
        self.group = ([0x99; 16], 3 - self.group.1);
        self.group_packet = 7;
        let plain = self.group_element();
        self.key_message(at, 0x1380, &plain, true);
    }

    /// A key message from the card.
    fn on_key_frame(&mut self, at: u64, f: &[u8], encrypted: bool) {
        assert_eq!(f[1..5], [3, 0, (f.len() - 4) as u8, 2]);
        assert!(u64::from_be_bytes(f[9..17].try_into().unwrap()) <= self.replay);
        assert_eq!(encrypted, self.keyed, "protected at the wrong time");
        let info = u16::from_be_bytes([f[5], f[6]]);
        let mut zeroed = f.to_vec();
        zeroed[81..97].fill(0);
        match info {
            0x10a => {
                self.snonce = f[17..49].to_vec();
                assert!(self.snonce.iter().any(|&b| b != 0));
                let mic = hmac(&self.keys()[..16], &[&zeroed]);
                if f[81..97] == mic[..16] {
                    let ours = b"\x30\x14\x01\0\0\x0f\xac\x04\x01\0\0\x0f\xac\x04\x01\0\0\x0f\xac\x02\0\0";
                    assert_eq!(&f[99..], ours);
                    self.message_3(at, encrypted);
                } else if self.quirk == Quirk::HangsUpOnWrongPassword {
                    self.management(at, 0xc0, &[15, 0]);
                } else {
                    self.message_1(at + 1_000_000, encrypted);
                }
            }
            0x30a | 0x302 => {
                let mic = hmac(&self.keys()[..16], &[&zeroed]);
                assert_eq!(f[81..97], mic[..16]);
                assert_eq!(f.len(), 99);
                if info == 0x302 {
                    self.group_replies += 1;
                } else if self.quirk == Quirk::LosesLastMessage && !self.lost {
                    self.lost = true;
                    self.message_3(at + 100_000, false);
                } else {
                    self.keyed = true;
                    self.current = self.keys()[32..].to_vec();
                }
            }
            _ => panic!("unexpected key message {info:x}"),
        }
    }

    fn on_ethernet(&mut self, at: u64, e: Vec<u8>) {
        if e[..6] == [255; 6] && e[12..14] == [8, 0] && e[36..38] == [0, 67] {
            assert_eq!(e[6..12], CARD);
            assert_eq!(ip_sum(&e[14..34]), 0xffff, "bad IP checksum");
            assert_eq!(u16::from_be_bytes([e[16], e[17]]) as usize, e.len() - 14);
            if self.quirk != Quirk::NoDhcp {
                self.dhcp(at, &e[42..]);
            }
        }
        self.got.push(e);
    }
    fn dhcp(&mut self, at: u64, m: &[u8]) {
        assert_eq!((m[0], &m[236..240]), (1, &[0x63, 0x82, 0x53, 0x63][..]));
        let answer = match m[242] {
            1 => 2,
            3 => {
                assert_eq!(m[243..255], [50, 4, 192, 168, 7, 23, 54, 4, 192, 168, 7, 1]);
                5
            }
            k => panic!("unexpected DHCP message {k}"),
        };
        let mut d = m[..240].to_vec();
        d[0] = 2;
        d[16..20].copy_from_slice(&[192, 168, 7, 23]);
        d.extend([53, 1, answer, 54, 4, 192, 168, 7, 1, 1, 4, 255, 255, 254, 0]);
        d.extend([3, 4, 192, 168, 7, 1, 6, 8, 9, 9, 9, 9, 1, 1, 1, 1, 255]);
        let mut u = [&[0u8, 67, 0, 68][..], &(8 + d.len() as u16).to_be_bytes(), &[0, 0], &d].concat();
        let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0, 192, 168, 7, 1, 255, 255, 255, 255];
        ip[2..4].copy_from_slice(&(20 + u.len() as u16).to_be_bytes());
        let sum = !ip_sum(&ip);
        ip[10..12].copy_from_slice(&sum.to_be_bytes());
        ip.append(&mut u);
        // Once by broadcast, once directly, to test both keys.
        let to = if answer == 2 { [255; 6] } else { CARD };
        self.data(at, to, ROUTER, &[&[8, 0][..], &ip].concat(), true);
    }
}

fn ip_sum(b: &[u8]) -> u16 {
    let s: u32 = b.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as u32).sum();
    (s % 0xffff + if s % 0xffff == 0 { 0xffff } else { 0 }) as u16
}

impl Chip {
    fn ap(&mut self) -> &mut Ap {
        self.ap.as_mut().unwrap()
    }
    /// Delivers what is due.
    pub fn run_air(&mut self) {
        let now = self.clock;
        while let Some(i) = self.ap.as_ref().and_then(|a| a.queue.iter().position(|q| q.0 <= now)) {
            let (_, ring, data) = self.ap().queue.remove(i).unwrap();
            if le32(&data, 0) >> 27 == 6 {
                let slot = le32(&data, 12) >> 16 & 0x7fff;
                self.ap().unfinished.retain(|&s| s as u32 != slot);
            }
            self.deliver(ring, &data);
        }
    }

    /// Whether a unified command belongs to joining and not to the setup.
    pub fn joining(&self, id: u8) -> bool {
        let known = |a: &Ap| matches!(id, 3 | 0x27) || !a.states.is_empty();
        self.ap.as_ref().is_some_and(known)
    }
    /// Commands that only joining uses. Returns whether to answer.
    pub fn on_join_command(&mut self, id: u8, body: &[u8]) -> bool {
        let at = self.clock + 3000;
        let channel = self.ap().channel;
        let band = (channel > 14) as u8;
        match id {
            0x27 => {
                assert_eq!(body[..4], [0; 4]);
                if body[4] == 0 {
                    assert_eq!((body.len(), body[6], body[24]), (28, 24, 0xff));
                    assert_eq!(body[10..15], [channel, 0, 1 + band, 0, channel]);
                    assert_eq!(le32(body, 20), 1000);
                    let mut e = vec![0u8; 60];
                    e[..4].copy_from_slice(&(7u32 << 27 | 60).to_le_bytes());
                    e[28] = 0x27;
                    e[30] = 4;
                    e[42] = 20;
                    e[45] = body[9];
                    self.ap().queue.push_back((at, 0xd4500, e));
                    self.ap().on_channel = true;
                } else {
                    assert_eq!((body.len(), body[4], body[6], body[10]), (16, 1, 12, 0xff));
                    self.ap().on_channel = false;
                }
                return false;
            }
            2 => {
                let mut tags = vec![];
                each_tlv(&body[4..], |tag, v| tags.push((tag, v.len())));
                if tags == [(0, 28), (15, 4)] {
                    assert_eq!(body[4 + 14..4 + 20], BSSID);
                    self.ap().network_set = true;
                } else {
                    assert_eq!(tags, [(2, 12)]);
                    assert_eq!(body[8..10], [channel, channel]);
                    assert_eq!(body[17], band);
                }
            }
            3 => self.on_station(body),
            _ => panic!("unknown unified command {id:02x}"),
        }
        true
    }
    fn on_station(&mut self, body: &[u8]) {
        let entry = body[1];
        assert_eq!(body[5], if entry == 19 { 0x0e } else { 0 });
        assert!(entry == 1 || entry == 19);
        if body[8] == 17 {
            assert_eq!((body.len(), body[2], body[10]), (88, 1, 44));
            assert_eq!((body[12], body[13], body[16], body[17], body[19]), (0, 1, 5, 36, 16));
            // Changing a key while the reply waits would spoil the reply.
            assert!(self.ap().unfinished.is_empty(), "key changed too early");
            self.ap().installed.push((entry, body[18], body[20..36].to_vec()));
            return;
        }
        let mut count = 0;
        let mut state = 0xff;
        each_tlv(&body[8..], |tag, v| {
            count += 1;
            match tag {
                0 => assert_eq!((v.len(), &v[8..14]), (16, &BSSID[..])),
                7 => state = v[4],
                13 => {
                    assert_eq!(v[..2], [entry, 1]);
                    let mut inner = 0;
                    each_tlv(&v[8..], |_, _| inner += 1);
                    assert_eq!(inner, v[2]);
                    assert_eq!(v[12..18], BSSID);
                }
                1 | 0x15 => {}
                _ => panic!("unknown part {tag}"),
            }
        });
        assert_eq!(count, body[2]);
        self.ap().states.push((entry, state));
    }

    /// A frame from the card. `b` is only the descriptor.
    pub fn on_transmit(&mut self, b: &[u8]) {
        assert_eq!(b.len(), 64);
        let len = (le32(b, 0) & 0xffff) as usize - 32;
        let slot = le32(b, 32) as u16 & 0x7fff;
        assert_eq!(le32(b, 44) & 0xffff, len as u32 | 0x8000);
        let f = unsafe { std::slice::from_raw_parts(self.at(le32(b, 40), len as u32), len) }.to_vec();
        assert_eq!(le32(b, 4) & 0x3ff, 1);
        assert_eq!(le32(b, 8) & 0x3f, (f[0] as u32 >> 2 & 3) << 4 | f[0] as u32 >> 4);
        let encrypted = f[1] & 0x40 != 0;
        assert_eq!(le32(b, 12) >> 1 & 1, encrypted as u32);
        assert_eq!((&f[4..10], &f[10..16]), (&BSSID[..], &CARD[..]));

        let now = self.clock;
        assert!(!self.ap().unfinished.contains(&slot), "slot reused too early");
        self.ap().unfinished.push(slot);
        let mut done = vec![0u8; 16];
        done[..4].copy_from_slice(&(6u32 << 27 | 1 << 16 | 16).to_le_bytes());
        done[8..12].copy_from_slice(&(1u32 << 31 | 1 << 14).to_le_bytes());
        done[12..16].copy_from_slice(&((slot as u32) << 16).to_le_bytes());
        self.ap().queue.push_back((now + 700, 0xd4500, done));
        let at = now + 2000;
        let keys = self.ap().installed.clone();
        let ap = self.ap();
        match f[0] {
            0xb0 => {
                assert!(ap.on_channel && ap.states == [(1, 0)]);
                assert_eq!(f[24..], [0, 0, 1, 0, 0, 0]);
                if ap.quirk != Quirk::NeverAuthenticates {
                    ap.management(at, 0xb0, &[0, 0, 2, 0, 0, 0]);
                }
            }
            0x00 => {
                assert!(ap.on_channel);
                assert_eq!(f[28..38], *b"\0\x08home net");
                let mut seen = vec![];
                let mut rest = &f[28..];
                while !rest.is_empty() {
                    seen.push(rest[0]);
                    rest = &rest[2 + rest[1] as usize..];
                }
                assert_eq!(seen, if ap.channel > 14 { vec![0, 1, 48] } else { vec![0, 1, 50, 48] });
                if ap.quirk == Quirk::RefusesAssociation {
                    ap.management(at, 0x10, &[0x11, 0, 17, 0, 0, 0]);
                    return;
                }
                ap.management(at, 0x10, &[0x11, 0, 0, 0, 1, 0xc0]);
                ap.message_1(at + 500, false);
            }
            0xc0 => ap.goodbye = true,
            8 => {
                assert!(ap.network_set && ap.states == [(1, 0), (1, 2), (19, 0xff)]);
                assert_eq!((f[1] & 3, &f[24..30]), (1, &LLC[..]));
                if encrypted {
                    let key = keys.iter().rev().find(|k| k.0 == 1).expect("no key to encrypt with");
                    assert_eq!(key.2, ap.current, "wrong key");
                }
                if f[30..32] == [0x88, 0x8e] {
                    ap.on_key_frame(at, &f[32..], encrypted);
                } else {
                    assert!(encrypted, "data sent in the clear");
                    ap.on_ethernet(at, [&f[16..22], &f[10..16], &f[30..]].concat());
                }
            }
            t => panic!("unexpected frame type {t:x}"),
        }
    }
}

fn each_tlv(mut b: &[u8], mut f: impl FnMut(u8, &[u8])) {
    while !b.is_empty() {
        let len = u16::from_le_bytes([b[2], b[3]]) as usize;
        assert!(len >= 4);
        f(b[0], &b[4..len]);
        b = &b[len..];
    }
}

fn near(channel: u8, akms: &[u8], quirk: Quirk) -> (Mt7902<Chip>, Network) {
    let mut d = new(Mode::Normal);
    d.hw.ap = Some(Ap::new(channel, akms, quirk));
    d.start().unwrap();
    let net = d.scan().unwrap().0.into_iter().find(|n| n.ssid == "home net").unwrap();
    (d, net)
}
fn run_for(d: &mut Mt7902<Chip>, us: u64) {
    for _ in 0..us / 50 {
        d.poll();
        d.hw.delay_us(50);
    }
}

#[test]
fn joins_and_gets_an_address() {
    for (channel, akms) in [(149, &[2u8, 8][..]), (6, &[2])] {
        let (mut d, net) = near(channel, akms, Quirk::None);
        d.join(&net, PASSWORD).unwrap_or_else(|e| panic!("{e}\n{}", d.hw.log));
        assert_eq!(d.connected().unwrap().ssid, "home net");
        let lease = dhcp::request(&mut d).unwrap();
        let want = Lease {
            address: [192, 168, 7, 23],
            mask: [255, 255, 254, 0],
            router: Some([192, 168, 7, 1]),
            dns: Some([9, 9, 9, 9]),
        };
        assert_eq!(lease, want);
        let keys = d.hw.ap().keys();
        assert_eq!(d.hw.ap().installed, [(1, 0, keys[32..].to_vec()), (19, 1, vec![0x77; 16])]);

        // Many frames, around the transmit ring several times.
        for i in 0..100u8 {
            let e = [&ROUTER[..], &CARD, &[0x12, 0x34, i], &vec![i; 1497]].concat();
            d.send_ethernet(&e).unwrap();
            run_for(&mut d, 100);
        }
        run_for(&mut d, 5000);
        assert_eq!(d.hw.ap().got.len(), 102);
        assert_eq!(d.hw.ap().got[101][14], 99);
        assert!(d.send_ethernet(&[0; 1600]).is_err());

        d.leave();
        assert!(d.hw.ap().goodbye && d.connected().is_none());
        assert!(d.send_ethernet(&[0; 60]).is_err());
    }
}

#[test]
fn refuses_what_it_cannot_join() {
    for (akms, text) in [(&[8u8][..], "WPA3"), (&[1], "password"), (&[6], "")] {
        let (mut d, net) = near(149, akms, Quirk::None);
        let e = d.join(&net, PASSWORD).unwrap_err();
        assert!(e.contains(text), "{e}");
        assert!(d.hw.ap().states.is_empty());
    }
    let (mut d, net) = near(149, &[2], Quirk::None);
    assert!(d.join(&net, "short").is_err());
}

#[test]
fn explains_failures() {
    for (quirk, password, text) in [
        (Quirk::None, "wrong horse", "wrong password"),
        (Quirk::HangsUpOnWrongPassword, "wrong horse", "wrong password"),
        (Quirk::NeverAuthenticates, PASSWORD, "did not answer"),
        (Quirk::RefusesAssociation, PASSWORD, "did not let us join"),
        (Quirk::ForgedBeacon, PASSWORD, ""),
    ] {
        let (mut d, net) = near(149, &[2], quirk);
        let e = d.join(&net, password).unwrap_err();
        assert!(e.contains(text), "{quirk:?}: {e}");
        assert!(d.connected().is_none() && d.hw.ap().installed.is_empty());
    }
    let (mut d, net) = near(149, &[2], Quirk::NoDhcp);
    d.join(&net, PASSWORD).unwrap();
    assert_eq!(dhcp::request(&mut d).unwrap_err(), "the router did not give us an address");
}

#[test]
fn can_try_again_after_a_wrong_password() {
    let (mut d, net) = near(149, &[2], Quirk::None);
    d.join(&net, "wrong horse").unwrap_err();
    // The chip restarts, so it forgets everything and gets its firmware again.
    d.hw.started = false;
    d.hw.received.clear();
    d.hw.events = 0;
    d.hw.frames = 0;
    d.hw.regs.clear();
    d.hw.ap = Some(Ap::new(149, &[2], Quirk::None));
    d.join(&net, PASSWORD).unwrap_or_else(|e| panic!("{e}\n{}", d.hw.log));
    dhcp::request(&mut d).unwrap();
}

#[test]
fn never_installs_a_key_twice() {
    let (mut d, net) = near(149, &[2], Quirk::LosesLastMessage);
    d.join(&net, PASSWORD).unwrap();
    run_for(&mut d, 200_000);
    assert!(d.hw.ap().lost && d.hw.ap().keyed, "message 3 was not answered again");
    assert_eq!(d.hw.ap().installed.len(), 2);
}

#[test]
fn follows_key_changes() {
    let (mut d, net) = near(149, &[2], Quirk::None);
    d.join(&net, PASSWORD).unwrap();
    run_for(&mut d, 5000);
    let now = d.hw.clock;
    d.hw.ap().change_group_key(now);
    run_for(&mut d, 5000);
    assert_eq!(d.hw.ap().group_replies, 1);
    assert_eq!(d.hw.ap().installed[2], (19, 2, vec![0x99; 16]));
    dhcp::request(&mut d).unwrap();
    // The access point also replaces the main key.
    d.hw.ap().anonce = [0x3c; 32];
    let now = d.hw.clock;
    d.hw.ap().packet = 1000;
    d.hw.ap().message_1(now, true);
    run_for(&mut d, 8000);
    let keys = d.hw.ap().keys();
    assert_eq!(d.hw.ap().installed.len(), 4);
    assert_eq!(d.hw.ap().installed[3], (1, 0, keys[32..].to_vec()));
    assert!(d.connected().is_some());
}

#[test]
fn drops_replayed_and_unprotected_data() {
    let (mut d, net) = near(149, &[2], Quirk::None);
    d.join(&net, PASSWORD).unwrap();
    run_for(&mut d, 5000);
    let now = d.hw.clock;
    let ap = d.hw.ap();
    ap.data(now, CARD, ROUTER, b"\x12\x34first", true);
    ap.packet -= 1;
    ap.data(now, CARD, ROUTER, b"\x12\x34again", true);
    ap.data(now, CARD, ROUTER, b"\x12\x34clear", false);
    ap.group_packet = 3; // older than the key message said
    ap.data(now, [255; 6], ROUTER, b"\x12\x34older", true);
    ap.data(now, CARD, ROUTER, b"\x12\x34second", true);
    d.hw.delay_us(100);
    let mut got = vec![];
    while let Some(e) = d.receive_ethernet() {
        got.push(e);
    }
    let wrap = |s: &[u8]| [&CARD[..], &ROUTER, &[0x12, 0x34], s].concat();
    assert_eq!(got, [wrap(b"first"), wrap(b"second")]);
    // Being thrown out is noticed.
    let now = d.hw.clock;
    d.hw.ap().management(now, 0xc0, &[7, 0]);
    run_for(&mut d, 500);
    assert!(d.connected().is_none());
}

#[test]
fn survives_damaged_frames_while_joined() {
    let (mut d, net) = near(149, &[2], Quirk::None);
    d.join(&net, PASSWORD).unwrap();
    run_for(&mut d, 5000);
    let mut r = Rng(3);
    for _ in 0..20_000 {
        let now = d.hw.clock;
        let ap = d.hw.ap();
        match r.below(3) {
            0 => ap.data(now, CARD, ROUTER, b"\x08\0E\0\0\x20data data data data", true),
            1 => ap.key_message(now, 0x1380, b"\xdd\x16\0\x0f\xac\x01\x01\0aaaaaaaaaaaaaaaa", true),
            _ => ap.message_1(now, true),
        }
        let b = &mut ap.queue.back_mut().unwrap().2;
        for _ in 0..1 + r.below(4) {
            let i = 4 + r.below(b.len() - 4);
            b[i] = r.below(256) as u8;
        }
        if r.below(3) == 0 {
            b.truncate(24 + r.below(b.len() - 24));
        }
        // Bad key replies would trip the access point's own checks.
        let frame = ap.queue.pop_back().unwrap().2;
        if let Some(rx) = strip(&frame) {
            let _ = parse_beacon(&rx);
        }
        let mut s = wpa::Supplicant::new(ap.master, BSSID, CARD, rsn(&[2])[2..].to_vec(), [1; 32]);
        let at = r.below(frame.len());
        let _ = s.on_frame(&frame[at..], false, [2; 32]);
        if frame.len() > 72 {
            let _ = s.on_frame(&frame[72..], true, [2; 32]);
        }
        if le32(&frame, 4) >> 11 & 1 == 1 && frame.len() > 73 && frame[70..72] != [0x88, 0x8e] {
            d.hw.deliver(0xd4520, &frame);
        }
        while d.receive_ethernet().is_some() {}
    }
}

#[test]
fn cryptography_matches_published_examples() {
    let hex = |s: &str| -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
    };
    assert_eq!(wpa::sha1(&[b"a", b"bc"])[..], hex("a9993e364706816aba3e25717850c26c9cd0d89d"));
    // IEEE 802.11-2020, J.4.2.
    let key = wpa::master_key(b"password", b"IEEE");
    assert_eq!(key[..], hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"));
    let key = wpa::master_key(b"ThisIsAPassword", b"ThisIsASSID");
    assert_eq!(key[..], hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af"));
    // RFC 3394, 4.1.
    let kek: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
    let mut wrapped = hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
    let plain = hex("00112233445566778899aabbccddeeff");
    assert_eq!(wpa::unwrap_key(&kek, &wrapped).unwrap(), plain);
    wrapped[9] ^= 1;
    assert!(wpa::unwrap_key(&kek, &wrapped).is_none());
    // Random ones against the crates.
    let mut r = Rng(5);
    for i in 0..200 {
        let mut bytes = |n: usize| (0..n).map(|_| r.below(256) as u8).collect::<Vec<u8>>();
        let (k, p) = (bytes(16), bytes(16 + i % 9 * 8));
        assert_eq!(wpa::unwrap_key(&k[..].try_into().unwrap(), &wrap(&k, &p)).unwrap(), p);
    }
}
