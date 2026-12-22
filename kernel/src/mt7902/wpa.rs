//! WPA2-Personal: turning a password into keys, and the client's side of the
//! four-way and group key handshakes (IEEE 802.11-2020, 12.7).
//!
//! Only the parts a client needs are here. The Wi-Fi chip encrypts the data
//! frames itself, so AES is only used to unwrap the keys that the access point
//! sends.

use alloc::vec::Vec;

pub fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut h = Sha1::new();
    parts.iter().for_each(|p| h.update(p));
    h.finish()
}

#[derive(Clone)]
struct Sha1 {
    state: [u32; 5],
    block: [u8; 64],
    len: u64,
}

impl Sha1 {
    fn new() -> Self {
        let state = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
        Sha1 { state, block: [0; 64], len: 0 }
    }
    fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.block[(self.len % 64) as usize] = b;
            self.len += 1;
            if self.len % 64 == 0 {
                self.compress();
            }
        }
    }
    fn compress(&mut self) {
        let mut w = [0u32; 80];
        for (w, b) in w.iter_mut().zip(self.block.chunks_exact(4)) {
            *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => (b & c | !b & d, 0x5a827999),
                1 => (b ^ c ^ d, 0x6ed9eba1),
                2 => (b & c | b & d | c & d, 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e);
            let t = t.wrapping_add(k).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e]) {
            *s = s.wrapping_add(v);
        }
    }
    fn finish(mut self) -> [u8; 20] {
        let bits = self.len * 8;
        self.update(&[0x80]);
        while self.len % 64 != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0; 20];
        for (o, s) in out.chunks_exact_mut(4).zip(self.state) {
            o.copy_from_slice(&s.to_be_bytes());
        }
        out
    }
}

/// HMAC-SHA1 with the key already absorbed, so that it can be reused cheaply.
struct Hmac {
    inner: Sha1,
    outer: Sha1,
}

impl Hmac {
    fn new(key: &[u8]) -> Self {
        let mut k = [0u8; 64];
        if key.len() > 64 {
            k[..20].copy_from_slice(&sha1(&[key]));
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        let (mut inner, mut outer) = (Sha1::new(), Sha1::new());
        inner.update(&k.map(|b| b ^ 0x36));
        outer.update(&k.map(|b| b ^ 0x5c));
        Hmac { inner, outer }
    }
    fn mac(&self, parts: &[&[u8]]) -> [u8; 20] {
        let (mut inner, mut outer) = (self.inner.clone(), self.outer.clone());
        parts.iter().for_each(|p| inner.update(p));
        outer.update(&inner.finish());
        outer.finish()
    }
}

/// The 256-bit master key for a password and network name (PBKDF2).
pub fn master_key(password: &[u8], ssid: &[u8]) -> [u8; 32] {
    let hmac = Hmac::new(password);
    let mut out = [0u8; 32];
    for (i, chunk) in out.chunks_mut(20).enumerate() {
        let mut u = hmac.mac(&[ssid, &(i as u32 + 1).to_be_bytes()]);
        let mut t = u;
        for _ in 1..4096 {
            u = hmac.mac(&[&u]);
            t.iter_mut().zip(u).for_each(|(t, u)| *t ^= u);
        }
        chunk.copy_from_slice(&t[..chunk.len()]);
    }
    out
}

// ---- AES-128, decryption only ----

fn xtime(b: u8) -> u8 {
    b << 1 ^ (b >> 7) * 0x1b
}
fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0;
    while b != 0 {
        r ^= a * (b & 1);
        a = xtime(a);
        b >>= 1;
    }
    r
}

struct Aes {
    round_keys: [[u8; 16]; 11],
    inverse_sbox: [u8; 256],
}

impl Aes {
    fn new(key: &[u8; 16]) -> Self {
        // Walk the field with generator 3 and its inverse to get the S-box.
        let (mut sbox, mut inverse_sbox) = ([0u8; 256], [0u8; 256]);
        let (mut p, mut q) = (1u8, 1u8);
        loop {
            p ^= xtime(p);
            q = gmul(q, 0xf6);
            let s = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
            sbox[p as usize] = s ^ 0x63;
            if p == 1 {
                break;
            }
        }
        sbox[0] = 0x63;
        for (i, &s) in sbox.iter().enumerate() {
            inverse_sbox[s as usize] = i as u8;
        }
        let mut round_keys = [*key; 11];
        let mut rcon = 1;
        for r in 1..11 {
            let prev = round_keys[r - 1];
            let mut k = prev;
            for i in 0..4 {
                k[i] ^= sbox[prev[12 + (i + 1) % 4] as usize];
            }
            k[0] ^= rcon;
            rcon = xtime(rcon);
            for i in 4..16 {
                k[i] ^= k[i - 4];
            }
            round_keys[r] = k;
        }
        Aes { round_keys, inverse_sbox }
    }
    fn decrypt(&self, block: &mut [u8; 16]) {
        let add = |b: &mut [u8; 16], k: &[u8; 16]| b.iter_mut().zip(k).for_each(|(b, k)| *b ^= k);
        add(block, &self.round_keys[10]);
        for r in (0..10).rev() {
            let old = *block;
            for i in 0..16 {
                // Undo the row shift and the S-box together.
                block[(i + i % 4 * 4) % 16] = self.inverse_sbox[old[i] as usize];
            }
            add(block, &self.round_keys[r]);
            if r > 0 {
                for c in block.chunks_exact_mut(4) {
                    let o = [c[0], c[1], c[2], c[3]];
                    for (i, c) in c.iter_mut().enumerate() {
                        *c = gmul(o[i], 14)
                            ^ gmul(o[(i + 1) % 4], 11)
                            ^ gmul(o[(i + 2) % 4], 13)
                            ^ gmul(o[(i + 3) % 4], 9);
                    }
                }
            }
        }
    }
}

/// AES key unwrap (RFC 3394). `None` if the data was damaged.
pub fn unwrap_key(kek: &[u8; 16], wrapped: &[u8]) -> Option<Vec<u8>> {
    if wrapped.len() < 24 || wrapped.len() % 8 != 0 {
        return None;
    }
    let aes = Aes::new(kek);
    let mut a: [u8; 8] = wrapped[..8].try_into().ok()?;
    let mut out = wrapped[8..].to_vec();
    let n = out.len() / 8;
    for t in (1..=6 * n).rev() {
        let r = &mut out[(t - 1) % n * 8..][..8];
        let mut block = [0u8; 16];
        block[..8].copy_from_slice(&(u64::from_be_bytes(a) ^ t as u64).to_be_bytes());
        block[8..].copy_from_slice(r);
        aes.decrypt(&mut block);
        a.copy_from_slice(&block[..8]);
        r.copy_from_slice(&block[8..]);
    }
    (a == [0xa6; 8]).then_some(out)
}

// ---- Handshakes ----

/// The RSN element's body that we send when joining: WPA2, AES, password.
pub const OUR_RSN: [u8; 20] = [
    1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0,
];

// Bits in the "key information" field.
const PAIRWISE: u16 = 1 << 3;
const INSTALL: u16 = 1 << 6;
const ACK: u16 = 1 << 7;
const MIC: u16 = 1 << 8;
const SECURE: u16 = 1 << 9;
const ENCRYPTED: u16 = 1 << 12;

/// Length of a key message up to its variable part.
const FIXED: usize = 99;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GroupKey {
    pub key: [u8; 16],
    pub id: u8,
    /// The number of the last broadcast packet sent with this key.
    pub packet: u64,
}

/// What to do after a key message: send `reply`, then install the keys.
#[derive(Default)]
pub struct Outcome {
    pub reply: Vec<u8>,
    pub pairwise: Option<[u8; 16]>,
    pub group: Option<GroupKey>,
}

/// The client's state for one connection.
pub struct Supplicant {
    master: [u8; 32],
    ap: [u8; 6],
    me: [u8; 6],
    /// The RSN element's body from the access point's beacon.
    ap_rsn: Vec<u8>,
    nonce: [u8; 32],
    /// The transient key: 16 bytes each for MIC, key wrap and data.
    keys: Option<[u8; 48]>,
    group: Option<([u8; 16], u8)>,
    replay: Option<u64>,
    /// Requests for a proof of the password, since the last success.
    pub challenges: u32,
}

impl Supplicant {
    pub fn new(
        master: [u8; 32],
        ap: [u8; 6],
        me: [u8; 6],
        ap_rsn: Vec<u8>,
        nonce: [u8; 32],
    ) -> Self {
        Supplicant {
            master,
            ap,
            me,
            ap_rsn,
            nonce,
            keys: None,
            group: None,
            replay: None,
            challenges: 0,
        }
    }

    /// Whether the password was proven right and all keys are known.
    pub fn done(&self) -> bool {
        self.keys.is_some() && self.group.is_some()
    }

    fn derive(&self, ap_nonce: &[u8]) -> [u8; 48] {
        let (a, b) = (self.ap.min(self.me), self.ap.max(self.me));
        let mine = &self.nonce[..];
        let (x, y) = if mine < ap_nonce { (mine, ap_nonce) } else { (ap_nonce, mine) };
        let hmac = Hmac::new(&self.master);
        let mut out = [0u8; 48];
        for (i, chunk) in out.chunks_mut(20).enumerate() {
            let t = hmac.mac(&[b"Pairwise key expansion\0", &a, &b, x, y, &[i as u8]]);
            chunk.copy_from_slice(&t[..chunk.len()]);
        }
        out
    }

    /// Handles one EAPOL frame. `encrypted` says how it arrived and `fresh` is
    /// random. `None` means that the frame must be ignored.
    pub fn on_frame(&mut self, f: &[u8], encrypted: bool, fresh: [u8; 32]) -> Option<Outcome> {
        // Version, packet type 3 (key), body length, then descriptor type 2.
        let body = u16::from_be_bytes([*f.get(2)?, *f.get(3)?]) as usize;
        let f = f.get(..4 + body)?;
        if f.len() < FIXED || f[1] != 3 || f[4] != 2 {
            return None;
        }
        let info = u16::from_be_bytes([f[5], f[6]]);
        let replay = u64::from_be_bytes(f[9..17].try_into().ok()?);
        let data = f.get(FIXED..FIXED + u16::from_be_bytes([f[97], f[98]]) as usize)?;
        // Version 2 means HMAC-SHA1 and AES key wrap.
        if info & 7 != 2 || info & ACK == 0 || self.replay.is_some_and(|r| replay <= r) {
            return None;
        }
        if info & (PAIRWISE | MIC) == PAIRWISE {
            // Message 1 is not protected, so it changes nothing that matters.
            if self.keys.is_some() {
                if !encrypted {
                    return None;
                }
                self.nonce = fresh;
            }
            self.challenges += 1;
            let mut rsn = [0u8; 22];
            rsn[..2].copy_from_slice(&[48, 20]);
            rsn[2..].copy_from_slice(&OUR_RSN);
            let keys = self.derive(&f[17..49]);
            let reply = self.reply(f, PAIRWISE, &keys, &rsn);
            return Some(Outcome { reply, ..Default::default() });
        }
        if info & (MIC | SECURE | ENCRYPTED) != MIC | SECURE | ENCRYPTED {
            return None;
        }
        let pairwise = info & PAIRWISE != 0;
        if pairwise && info & INSTALL == 0 {
            return None;
        }
        let keys = if pairwise { self.derive(&f[17..49]) } else { self.keys? };
        if mic(&keys, f) != f[81..97] {
            return None;
        }
        // From here on the message is known to come from the access point.
        let plain = unwrap_key(keys[16..32].try_into().ok()?, data)?;
        let mut group = None;
        let mut rsn = None;
        let mut rest = &plain[..];
        while let [id, len, tail @ ..] = rest {
            let Some(v) = tail.get(..*len as usize) else { break };
            match (*id, v) {
                (48, v) => rsn = rsn.or(Some(v)),
                (0xdd, [0, 0x0f, 0xac, 1, flags, _, key @ ..]) => {
                    let mut packet = [0u8; 8];
                    packet[..6].copy_from_slice(&f[65..71]);
                    let packet = u64::from_le_bytes(packet);
                    group = Some(GroupKey { key: key.try_into().ok()?, id: flags & 3, packet });
                }
                _ => {}
            }
            rest = &tail[*len as usize..];
        }
        let group = group?;
        // A different element here means that someone forged the beacon.
        if pairwise && rsn != Some(&self.ap_rsn[..]) {
            return None;
        }
        self.replay = Some(replay);
        let reply = self.reply(f, info & PAIRWISE | SECURE, &keys, &[]);
        // Installing a key again would reset its packet numbers, which is the
        // KRACK attack. So a repeated message only gets a repeated reply.
        let new_pair = self.keys.is_none_or(|k| k[32..] != keys[32..]);
        let new_group = self.group != Some((group.key, group.id));
        self.keys = Some(keys);
        self.group = Some((group.key, group.id));
        self.challenges = 0;
        Some(Outcome {
            reply,
            pairwise: new_pair.then(|| keys[32..].try_into().unwrap_or([0; 16])),
            group: new_group.then_some(group),
        })
    }

    fn reply(&self, request: &[u8], info: u16, keys: &[u8; 48], data: &[u8]) -> Vec<u8> {
        let mut f = request[..FIXED].to_vec();
        f[2..4].copy_from_slice(&((FIXED - 4 + data.len()) as u16).to_be_bytes());
        f[5..7].copy_from_slice(&(2 | MIC | info).to_be_bytes());
        f[7..9].fill(0);
        f[17..97].fill(0);
        if !data.is_empty() {
            f[17..49].copy_from_slice(&self.nonce);
        }
        f[97..99].copy_from_slice(&(data.len() as u16).to_be_bytes());
        f.extend_from_slice(data);
        let mic = mic(keys, &f);
        f[81..97].copy_from_slice(&mic);
        f
    }
}

/// A key message's integrity code, which is computed with its own field zero.
fn mic(keys: &[u8; 48], f: &[u8]) -> [u8; 16] {
    let full = Hmac::new(&keys[..16]).mac(&[&f[..81], &[0; 16], &f[97..]]);
    let mut out = [0; 16];
    out.copy_from_slice(&full[..16]);
    out
}
