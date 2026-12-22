// SPDX-License-Identifier: BSD-3-Clause-Clear
//! Joining a WPA2-Personal network, and sending and receiving data on it.
//!
//! The commands and the transmit descriptor are adapted from Linux mt76, like
//! the rest of the driver. The connection is a plain 802.11a/g one (up to
//! 54 Mbit/s) on a 20 MHz channel, which every access point understands.

use alloc::collections::VecDeque;

use super::wpa::{self, GroupKey, OUR_RSN, Supplicant};
use super::*;

/// The chip's station table entries for the access point and for broadcasts.
const AP_ENTRY: u8 = 1;
const BROADCAST_ENTRY: u8 = 19;

/// Received Ethernet frames that are kept until someone asks for them.
const MAX_QUEUED: usize = 32;

const ETHERTYPE_EAPOL: [u8; 2] = [0x88, 0x8e];
const LLC: [u8; 6] = [0xaa, 0xaa, 3, 0, 0, 0];

/// Legacy rates in units of 500 kbit/s, slowest first.
const CCK_RATES: [u8; 4] = [2, 4, 11, 22];
const OFDM_RATES: [u8; 8] = [12, 18, 24, 36, 48, 72, 96, 108];

pub(super) struct Link {
    net: Network,
    supplicant: Supplicant,
    aid: u16,
    encrypted: bool,
    /// The last packet number received, for each key.
    pairwise_packet: u64,
    group_packet: [u64; 4],
    management: VecDeque<Vec<u8>>,
    key_frames: VecDeque<(Vec<u8>, bool)>,
    data: VecDeque<Vec<u8>>,
    channel_granted: bool,
    /// The reason code, once the access point has ended the connection.
    ended: Option<u16>,
}

fn tlv(tag: u16, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + body.len());
    v.extend_from_slice(&tag.to_le_bytes());
    v.extend_from_slice(&(4 + body.len() as u16).to_le_bytes());
    v.extend_from_slice(body);
    v
}

impl Network {
    fn is_5ghz(&self) -> bool {
        self.channel > 14
    }
    /// Whether this driver can join, and if not, why.
    pub fn joinable(&self) -> Result {
        match self.security {
            Security::Wpa2 | Security::Wpa2Wpa3 => {}
            Security::Wpa3 => return Err("this network needs WPA3, which is not supported yet"),
            _ => return Err("only networks with a WPA2 password are supported"),
        }
        const AES: [u8; 4] = [0, 0x0f, 0xac, 4];
        const PASSWORD: [u8; 4] = [0, 0x0f, 0xac, 2];
        let list = |at: usize| -> Option<(&[u8], usize)> {
            let n = le16(self.rsn.get(at..at + 2)?, 0) as usize;
            Some((self.rsn.get(at + 2..at + 2 + 4 * n)?, at + 2 + 4 * n))
        };
        let usable = || -> Option<bool> {
            let (ciphers, at) = list(6)?;
            let (logins, at) = list(at)?;
            let protection_required = self.rsn.get(at).is_some_and(|c| c & 0x40 != 0);
            Some(
                self.rsn[2..6] == AES
                    && ciphers.chunks_exact(4).any(|c| c == AES)
                    && logins.chunks_exact(4).any(|c| c == PASSWORD)
                    && !protection_required,
            )
        };
        match usable() {
            Some(true) => Ok(()),
            _ => Err("this network's kind of WPA2 is not supported"),
        }
    }
    /// Bit maps of the access point's rates: all of them, and the ones that
    /// every client must know. Bit 0 is the band's slowest rate.
    fn rate_maps(&self) -> (u16, u16) {
        let cck: &[u8] = if self.is_5ghz() { &[] } else { &CCK_RATES };
        let (mut all, mut basic) = (0, 0);
        for (i, rate) in cck.iter().chain(&OFDM_RATES).enumerate() {
            for r in self.rates.iter().filter(|&r| r & 0x7f == *rate) {
                all |= 1 << i;
                basic |= ((r >> 7) as u16) << i;
            }
        }
        (all, basic)
    }
}

impl<H: Hw> Mt7902<H> {
    /// Joins a WPA2 network. When this returns `Ok`, the password was right and
    /// the keys are in place.
    pub fn join(&mut self, net: &Network, password: &str) -> Result {
        net.joinable()?;
        if !(8..=63).contains(&password.len()) {
            return Err("a WPA2 password has 8 to 63 characters");
        }
        if self.joined_before {
            // The chip still knows the previous access point.
            log!(self, "Restarting the card first.");
            self.start()?;
        }
        if !self.ready {
            return Err("Wi-Fi is not running");
        }
        self.joined_before = true;
        let master = wpa::master_key(password.as_bytes(), &net.raw_ssid);
        let mut nonce = [0; 32];
        self.hw.random(&mut nonce);
        self.link = Some(Link {
            net: net.clone(),
            supplicant: Supplicant::new(master, net.bssid, self.mac, net.rsn.clone(), nonce),
            aid: 0,
            encrypted: false,
            pairwise_packet: 0,
            group_packet: [0; 4],
            management: VecDeque::new(),
            key_frames: VecDeque::new(),
            data: VecDeque::new(),
            channel_granted: false,
            ended: None,
        });
        let result = self
            .step("saying hello to the access point", Self::authenticate)
            .and_then(|_| self.step("asking to join", Self::associate))
            .and_then(|_| self.step("proving the password", Self::handshake));
        if result.is_err() {
            self.leave();
        }
        result
    }

    /// Leaves the network, if there is one.
    pub fn leave(&mut self) {
        if self.link.as_ref().is_some_and(|l| l.ended.is_none()) {
            // Reason 3: this client is leaving.
            let _ = self.send_management(0xc0, &[3, 0]);
            self.wait_sent(50);
        }
        self.link = None;
    }

    /// The network that the card is connected to.
    pub fn connected(&self) -> Option<&Network> {
        let up = |l: &&Link| l.encrypted && l.supplicant.done() && l.ended.is_none();
        self.link.as_ref().filter(up).map(|l| &l.net)
    }

    fn link(&mut self) -> Result<&mut Link> {
        self.link.as_mut().ok_or("not connected to a network")
    }

    // ---- Joining ----

    fn authenticate(&mut self) -> Result {
        self.clear_counters(AP_ENTRY)?;
        self.update_station(0)?;
        self.set_channel_access()?;
        self.take_channel()?;
        // Open system, message 1, no error. The real check comes later.
        let answer = self.exchange(0xb0, &[0, 0, 1, 0, 0, 0], 0xb0)?;
        self.release_channel()?;
        match answer.get(24..30) {
            Some([0, 0, 2, 0, 0, 0]) => Ok(()),
            _ => Err("the access point refused to talk to us"),
        }
    }

    fn associate(&mut self) -> Result {
        let net = self.link()?.net.clone();
        let (_, basic) = net.rate_maps();
        // An infrastructure network with a password; short slots and preambles.
        let capabilities = if net.is_5ghz() { 0x0011u16 } else { 0x0431 };
        let mut b = capabilities.to_le_bytes().to_vec();
        b.extend_from_slice(&[10, 0]); // wake up at least every 10 beacons
        b.extend_from_slice(&[0, net.raw_ssid.len() as u8]);
        b.extend_from_slice(&net.raw_ssid);
        let cck: &[u8] = if net.is_5ghz() { &[] } else { &CCK_RATES };
        let rates: Vec<u8> = cck
            .iter()
            .chain(&OFDM_RATES)
            .enumerate()
            .map(|(i, r)| r | ((basic >> i & 1) as u8) << 7)
            .collect();
        let (first, more) = rates.split_at(8);
        b.extend_from_slice(&[1, 8]);
        b.extend_from_slice(first);
        if !more.is_empty() {
            b.extend_from_slice(&[50, more.len() as u8]);
            b.extend_from_slice(more);
        }
        b.extend_from_slice(&[48, OUR_RSN.len() as u8]);
        b.extend_from_slice(&OUR_RSN);

        self.take_channel()?;
        let answer = self.exchange(0x00, &b, 0x10)?;
        let Some(&[_, _, s0, s1, a0, a1]) = answer.get(24..30) else {
            return Err("the access point's answer was too short");
        };
        let status = u16::from_le_bytes([s0, s1]);
        if status != 0 {
            log!(self, "  the access point said no (status {status})");
            return Err("the access point did not let us join");
        }
        self.link()?.aid = u16::from_le_bytes([a0, a1]) & 0x3fff;
        self.update_network()?;
        self.clear_counters(AP_ENTRY)?;
        self.update_station(2)?;
        self.update_broadcast_station()?;
        self.release_channel()
    }

    fn handshake(&mut self) -> Result {
        let end = self.hw.now_us() + 10_000_000;
        while self.connected().is_none() {
            self.poll();
            let link = self.link()?;
            let challenged = link.supplicant.challenges;
            if let Some(reason) = link.ended {
                log!(self, "  the access point ended the connection (reason {reason})");
            }
            // An access point never says "wrong password". It asks again, or
            // hangs up.
            if challenged > 3 || challenged > 0 && self.link()?.ended.is_some() {
                return Err("wrong password");
            }
            if self.link()?.ended.is_some() {
                return Err("the access point hung up");
            }
            if self.hw.cancelled() {
                return Err("stopped");
            }
            if self.hw.now_us() > end {
                let wrong = challenged > 0;
                return Err(if wrong { "wrong password" } else { "the access point went silent" });
            }
            self.hw.delay_us(50);
        }
        Ok(())
    }

    /// Sends a management frame until an answer of the wanted type arrives.
    fn exchange(&mut self, kind: u8, body: &[u8], answer: u8) -> Result<Vec<u8>> {
        self.link()?.management.clear();
        for _ in 0..3 {
            self.send_management(kind, body)?;
            let end = self.hw.now_us() + 300_000;
            while self.hw.now_us() < end {
                self.drain();
                let link = self.link()?;
                while let Some(f) = link.management.pop_front() {
                    if f[0] == answer {
                        return Ok(f);
                    }
                }
                if link.ended.is_some() {
                    return Err("the access point hung up");
                }
                self.hw.delay_us(50);
            }
        }
        Err("the access point did not answer")
    }

    // ---- Commands to the chip ----

    fn clear_counters(&mut self, entry: u8) -> Result {
        self.modify(WTBL_UPDATE, 0x3ff, entry as u32 | 1 << 12);
        if self.poll_reg(WTBL_UPDATE, 1 << 31, 0, 5) { Ok(()) } else { Err("station table is stuck") }
    }

    /// Reserves the radio for the network's channel for up to a second.
    fn take_channel(&mut self) -> Result {
        self.channel_token = self.channel_token.wrapping_add(1);
        let token = self.channel_token;
        let link = self.link()?;
        link.channel_granted = false;
        let (ch, band) = (link.net.channel, 1 + link.net.is_5ghz() as u8);
        let mut b = vec![0u8; 4];
        b.extend(tlv(0, &[0, token, ch, 0, band, 0, ch, 0, 0, ch, 0, 0, 0xe8, 3, 0, 0, 0xff, 0, 0, 0]));
        self.command(0x27, Kind::Unified, &b, false)?;
        let end = self.hw.now_us() + 1_000_000;
        while !self.link()?.channel_granted {
            if self.hw.now_us() > end {
                self.release_channel()?;
                return Err("the chip did not switch channels");
            }
            self.drain();
            self.hw.delay_us(50);
        }
        Ok(())
    }
    fn release_channel(&mut self) -> Result {
        let mut b = vec![0u8; 4];
        b.extend(tlv(1, &[0, self.channel_token, 0xff, 0, 0, 0, 0, 0]));
        self.command(0x27, Kind::Unified, &b, false)
    }

    /// How long to wait for a free channel: the same for all kinds of data.
    fn set_channel_access(&mut self) -> Result {
        let mut b = [0u8; 44];
        for class in b[..40].chunks_exact_mut(10) {
            put16(class, 0, 15);
            put16(class, 2, 1023);
            put16(class, 6, 2);
        }
        self.command(0x1d, Kind::Normal, &b, false)
    }

    /// Tells the chip about the network we joined.
    fn update_network(&mut self) -> Result {
        let net = self.link()?.net.clone();
        let mut b = vec![0u8; 44];
        put16(&mut b, 6, 32);
        b[8] = 1;
        put32(&mut b, 12, 1 | 1 << 16);
        b[18..24].copy_from_slice(&net.bssid);
        put16(&mut b, 24, BROADCAST_ENTRY as u16);
        put16(&mut b, 26, net.beacon_interval);
        b[28] = net.dtim;
        // What the card itself can do in this band.
        b[29] = if net.is_5ghz() { 0xb1 } else { 0x4e };
        put16(&mut b, 30, BROADCAST_ENTRY as u16);
        put16(&mut b, 32, if net.is_5ghz() { 0x78 } else { 0x53 });
        put16(&mut b, 36, 15);
        put16(&mut b, 38, 8);
        self.command(2, Kind::Unified, &b, true)?;
        // A 20 MHz channel, one antenna each way.
        let ch = net.channel;
        let mut b = vec![0u8; 4];
        b.extend(tlv(2, &[ch, ch, 0, 0, 1, 1, 1, 0, 0, net.is_5ghz() as u8, 0, 0]));
        self.command(2, Kind::Unified, &b, true)
    }

    fn station_command(&mut self, entry: u8, parts: &[Vec<u8>]) -> Result {
        let owner = if entry == BROADCAST_ENTRY { 0x0e } else { 0 };
        let mut b = vec![0, entry, parts.len() as u8, 0, 1, owner, 0, 0];
        parts.iter().for_each(|p| b.extend_from_slice(p));
        self.command(3, Kind::Unified, &b, true)
    }

    /// The hardware's part of a station table entry.
    fn hardware_entry(&mut self, entry: u8) -> Result<Vec<u8>> {
        let link = self.link()?;
        let broadcast = entry == BROADCAST_ENTRY;
        let mut general = [0u8; 16];
        general[..6].copy_from_slice(&link.net.bssid);
        if broadcast {
            general[6] = 0x0e;
        } else {
            put16(&mut general, 12, link.aid);
        }
        let mut parts = vec![
            tlv(0, &general),
            tlv(1, &[0, 1, 1, 1, 0, 0, 0, 0]),
            // Leave received frames in their 802.11 form.
            tlv(6, &[1, 0, 1, 0]),
        ];
        if !broadcast {
            parts.push(tlv(13, &[0; 4]));
        }
        let mut b = vec![entry, 1, parts.len() as u8, 0, 0, 0, 0, 0];
        parts.iter().for_each(|p| b.extend_from_slice(p));
        Ok(tlv(13, &b))
    }

    /// Describes the access point: state 0 before joining, 2 after.
    fn update_station(&mut self, state: u8) -> Result {
        let link = self.link()?;
        let (all, basic) = link.net.rate_maps();
        let mut general = [0u8; 16];
        put32(&mut general, 0, 2 | 1 << 16);
        general[4] = 2;
        put16(&mut general, 6, link.aid);
        general[8..14].copy_from_slice(&link.net.bssid);
        put16(&mut general, 14, if state == 0 { 3 } else { 1 });
        let mut phy = [0u8; 8];
        put16(&mut phy, 0, basic);
        phy[2] = if link.net.is_5ghz() { 8 } else { 3 };
        phy[5] = (2 * link.net.dbm + 220).clamp(0, 220) as u8;
        let mut rates = [0u8; 12];
        let map = if link.net.is_5ghz() { all << 6 } else { (all >> 4) << 6 | all & 15 };
        put16(&mut rates, 0, map);
        let hardware = self.hardware_entry(AP_ENTRY)?;
        let state = tlv(7, &[0, 0, 0, 0, state, 0, 0, 0]);
        let parts = [tlv(0, &general), tlv(0x15, &phy), tlv(1, &rates), state, hardware];
        self.station_command(AP_ENTRY, &parts)
    }
    fn update_broadcast_station(&mut self) -> Result {
        let hardware = self.hardware_entry(BROADCAST_ENTRY)?;
        self.station_command(BROADCAST_ENTRY, &[hardware])
    }

    fn install_key(&mut self, entry: u8, id: u8, key: &[u8; 16]) -> Result {
        // Room for two keys, of which one is used. The length field only
        // counts that one, as in Linux.
        let mut b = vec![0u8; 80];
        put16(&mut b, 0, 17);
        put16(&mut b, 2, 44);
        b[5] = 1;
        b[8..12].copy_from_slice(&[5, 36, id, 16]); // AES-CCMP
        b[12..28].copy_from_slice(key);
        self.station_command(entry, &[b])
    }

    // ---- Sending ----

    fn send_management(&mut self, kind: u8, body: &[u8]) -> Result {
        let bssid = self.link()?.net.bssid;
        let mut f = vec![kind, 0, 0, 0];
        f.extend_from_slice(&bssid);
        f.extend_from_slice(&self.mac);
        f.extend_from_slice(&bssid);
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(body);
        self.transmit(&f, true)
    }

    fn send_data(&mut self, to: &[u8], rest: &[u8], encrypt: bool, slow: bool) -> Result {
        let bssid = self.link()?.net.bssid;
        // Data, towards the access point.
        let mut f = vec![8, 1 | (encrypt as u8) << 6, 0, 0];
        f.extend_from_slice(&bssid);
        f.extend_from_slice(&self.mac);
        f.extend_from_slice(to);
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(&LLC);
        f.extend_from_slice(rest);
        self.transmit(&f, slow)
    }

    /// Sends an Ethernet frame (addresses, type, data) over the connection.
    pub fn send_ethernet(&mut self, frame: &[u8]) -> Result {
        if self.connected().is_none() {
            return Err("not connected to a network");
        }
        if !(14..=1514).contains(&frame.len()) {
            return Err("bad frame size");
        }
        self.send_data(&frame[..6], &frame[12..], true, false)
    }

    /// Queues one 802.11 frame. The chip fills in the sequence number, the
    /// encryption header and the checksums.
    fn transmit(&mut self, f: &[u8], slow: bool) -> Result {
        let Ring { size, next: slot, .. } = self.rings[DATA];
        if HEAD + f.len() > size as usize {
            return Err("frame too long");
        }
        // The chip reads the frame after it has taken the descriptor, so the
        // slot is only free once the chip has reported the frame as sent.
        let end = self.hw.now_us() + 1_000_000;
        while self.tx_busy & 1 << slot != 0 {
            if self.hw.now_us() > end {
                return Err("the transmitter is stuck");
            }
            self.drain();
            self.hw.delay_us(20);
        }
        let net = &self.link()?.net;
        let (kind, subtype) = ((f[0] >> 2 & 3) as u32, (f[0] >> 4) as u32);
        let management = kind == 0;
        let (queue, priority) = if management { (3, 7) } else { (1, 0) };
        let mut h = [0u8; HEAD];
        put32(&mut h, 0, (32 + f.len()) as u32 | queue << 25);
        put32(&mut h, 4, 1 << 31 | priority << 20 | 2 << 16 | 12 << 11 | AP_ENTRY as u32);
        put32(&mut h, 8, kind << 4 | subtype | if slow { 1 << 31 | 1 << 13 } else { 0 });
        let encrypt = (f[1] >> 6 & 1) as u32;
        put32(&mut h, 12, 15 << 11 | encrypt << 1 | (slow as u32) << 28);
        put32(&mut h, 20, 1);
        if slow {
            // The slowest rate that the access point requires.
            let first = net.rate_maps().1.trailing_zeros() % 16;
            let rate = if net.is_5ghz() || first >= 4 {
                const CODES: [u32; 8] = [11, 15, 10, 14, 9, 13, 8, 12];
                1 << 6 | CODES[(first as usize - if net.is_5ghz() { 0 } else { 4 }) % 8]
            } else {
                first
            };
            put32(&mut h, 24, rate << 16 | 1 << 2);
        }
        put32(&mut h, 28, kind << 20 | subtype << 16);
        // Where the frame itself is: right behind this header.
        put16(&mut h, 32, slot as u16 | 1 << 15);
        put32(&mut h, 40, self.buffer_phys(DATA, slot) + HEAD as u32);
        put16(&mut h, 44, f.len() as u16 | 1 << 15);
        self.tx_busy |= 1 << slot;
        if self.send_part(DATA, &h, f, HEAD) {
            Ok(())
        } else {
            self.tx_busy &= !(1 << slot);
            Err("the transmitter is stuck")
        }
    }

    /// Waits until everything has been sent, or the time is up.
    fn wait_sent(&mut self, ms: u64) {
        let end = self.hw.now_us() + ms * 1000;
        while self.tx_busy != 0 && self.hw.now_us() < end {
            self.drain();
            self.hw.delay_us(20);
        }
    }

    /// The chip reports which frames it is finished with.
    pub(super) fn on_sent(&mut self, b: &[u8]) {
        let mut left = le16(b, 2) & 0x3ff;
        for info in b.get(8..).unwrap_or(&[]).chunks_exact(4).map(|c| le32(c, 0)) {
            // Entries with the top bit only name the station.
            if info >> 31 == 0 {
                if left == 0 {
                    break;
                }
                left -= 1;
                let slot = info >> 16 & 0x7fff;
                if slot < self.rings[DATA].n {
                    self.tx_busy &= !(1 << slot);
                }
            }
        }
    }

    // ---- Receiving ----

    /// The oldest received Ethernet frame, if any.
    pub fn receive_ethernet(&mut self) -> Option<Vec<u8>> {
        self.poll();
        self.link.as_mut()?.data.pop_front()
    }

    pub(super) fn on_channel_event(&mut self, b: &[u8]) {
        if let Some(link) = &mut self.link {
            if b.len() >= 47 && le16(b, 40) == 0 && b[45] == self.channel_token {
                link.channel_granted = true;
            }
        }
    }
    pub(super) fn on_beacons_lost(&mut self) {
        if let Some(link) = &mut self.link {
            link.ended.get_or_insert(4);
        }
    }

    /// Sorts a received frame that is not a beacon.
    pub(super) fn on_frame(&mut self, rx: &Received) {
        let (Some(link), f) = (&mut self.link, rx.frame) else { return };
        // From our access point, complete, and long enough.
        if f.len() < 24 || f[10..16] != link.net.bssid || f[1] & 4 != 0 || f[22] & 15 != 0 {
            return;
        }
        let broadcast = f[4] & 1 != 0;
        if !broadcast && f[4..10] != self.mac {
            return;
        }
        match f[0] & 0x0c {
            0 => match f[0] {
                0xa0 | 0xc0 if f.len() >= 26 => link.ended = Some(le16(f, 24)),
                0xb0 | 0x10 if !broadcast && link.management.len() < 8 => {
                    link.management.push_back(f.to_vec());
                }
                _ => {}
            },
            // Data with content, from the access point.
            8 if f[0] & 0x40 == 0 && f[1] & 3 == 2 && !rx.aggregate => {
                let head = if f[0] & 0x80 != 0 { 26 } else { 24 };
                let Some(rest) = f.get(head..).and_then(|r| r.strip_prefix(&LLC)) else { return };
                if rest.len() < 2 {
                    return;
                }
                if rx.decrypted {
                    // Refuse packets that were recorded and sent again.
                    let last = if broadcast {
                        &mut link.group_packet[rx.key_id as usize & 3]
                    } else {
                        &mut link.pairwise_packet
                    };
                    match rx.packet {
                        Some(p) if p > *last && link.encrypted => *last = p,
                        _ => return,
                    }
                }
                if rest[..2] == ETHERTYPE_EAPOL {
                    if !broadcast && link.key_frames.len() < 8 {
                        link.key_frames.push_back((rest[2..].to_vec(), rx.decrypted));
                    }
                } else if rx.decrypted && link.data.len() < MAX_QUEUED {
                    let mut e = Vec::with_capacity(12 + rest.len());
                    e.extend_from_slice(&f[4..10]);
                    e.extend_from_slice(&f[16..22]);
                    e.extend_from_slice(rest);
                    link.data.push_back(e);
                }
            }
            _ => {}
        }
    }

    /// Answers key messages. The access point also sends these later on, to
    /// change the keys.
    pub(super) fn handle_key_frames(&mut self) {
        while let Some((frame, encrypted)) =
            self.link.as_mut().and_then(|l| l.key_frames.pop_front())
        {
            if let Err(e) = self.handle_key_frame(&frame, encrypted) {
                log!(self, "  key exchange: {e}");
            }
        }
    }
    fn handle_key_frame(&mut self, frame: &[u8], encrypted: bool) -> Result {
        let mut fresh = [0; 32];
        self.hw.random(&mut fresh);
        let link = self.link()?;
        let Some(todo) = link.supplicant.on_frame(frame, encrypted, fresh) else { return Ok(()) };
        let bssid = link.net.bssid;
        let mut rest = ETHERTYPE_EAPOL.to_vec();
        rest.extend_from_slice(&todo.reply);
        self.send_data(&bssid, &rest, encrypted, true)?;
        if todo.pairwise.is_none() && todo.group.is_none() {
            return Ok(());
        }
        // The reply must go out before the keys change.
        self.wait_sent(100);
        if let Some(key) = todo.pairwise {
            self.install_key(AP_ENTRY, 0, &key)?;
            let link = self.link()?;
            link.pairwise_packet = 0;
            link.encrypted = true;
        }
        if let Some(GroupKey { key, id, packet }) = todo.group {
            self.link()?.group_packet[id as usize & 3] = packet;
            self.install_key(BROADCAST_ENTRY, id, &key)?;
        }
        Ok(())
    }
}

/// Bytes in front of each frame: a descriptor and a list of buffers.
const HEAD: usize = 64;
