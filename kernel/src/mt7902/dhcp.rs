//! Asks the network's router for an address (DHCP, RFC 2131).

use alloc::vec::Vec;

use super::driver::{Hw, Mt7902, Result};

pub type Ip = [u8; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub address: Ip,
    pub mask: Ip,
    pub router: Option<Ip>,
    pub dns: Option<Ip>,
}

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;

fn checksum(data: &[u8]) -> [u8; 2] {
    let mut sum = 0u32;
    for pair in data.chunks(2) {
        sum += u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    (!sum as u16).to_be_bytes()
}

/// Finds an option in a DHCP message.
fn option(m: &[u8], code: u8) -> Option<&[u8]> {
    let mut rest = m.get(240..)?;
    loop {
        match rest {
            [0, tail @ ..] => rest = tail,
            [255, ..] | [] | [_] => return None,
            [id, len, tail @ ..] => {
                let v = tail.get(..*len as usize)?;
                if *id == code {
                    return Some(v);
                }
                rest = &tail[*len as usize..];
            }
        }
    }
}
fn ip_option(m: &[u8], code: u8) -> Option<Ip> {
    option(m, code)?.get(..4)?.try_into().ok()
}

fn build(kind: u8, mac: [u8; 6], id: [u8; 4], wanted: Option<(Ip, Ip)>) -> Vec<u8> {
    let mut m = Vec::with_capacity(342);
    m.extend_from_slice(&[0xff; 6]);
    m.extend_from_slice(&mac);
    m.extend_from_slice(&[8, 0]);
    // IPv4 and UDP headers; lengths and the checksum are filled in below.
    m.extend_from_slice(&[0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255]);
    m.extend_from_slice(&[0, 68, 0, 67, 0, 0, 0, 0]);
    let mut d = [0u8; 240];
    d[..4].copy_from_slice(&[1, 1, 6, 0]);
    d[4..8].copy_from_slice(&id);
    d[10] = 0x80; // answer by broadcast: we have no address yet
    d[28..34].copy_from_slice(&mac);
    d[236..].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
    m.extend_from_slice(&d);
    m.extend_from_slice(&[53, 1, kind]);
    if let Some((address, server)) = wanted {
        m.extend_from_slice(&[50, 4]);
        m.extend_from_slice(&address);
        m.extend_from_slice(&[54, 4]);
        m.extend_from_slice(&server);
    }
    m.extend_from_slice(&[55, 3, 1, 3, 6, 255]);
    m.resize(m.len().max(342), 0);
    let len = m.len();
    m[16..18].copy_from_slice(&((len - 14) as u16).to_be_bytes());
    m[38..40].copy_from_slice(&((len - 34) as u16).to_be_bytes());
    let sum = checksum(&m[14..34]);
    m[24..26].copy_from_slice(&sum);
    m
}

/// The DHCP message in an Ethernet frame, if it is an answer to ours.
fn parse<'a>(e: &'a [u8], mac: &[u8; 6], id: [u8; 4]) -> Option<&'a [u8]> {
    let ip = e.get(14..)?;
    let head = (*ip.first()? & 15) as usize * 4;
    if e[12..14] != [8, 0] || ip[0] >> 4 != 4 || head < 20 || checksum(ip.get(..head)?) != [0, 0] {
        return None;
    }
    let udp = ip.get(head..)?;
    if ip[9] != 17 || udp.get(..4)? != [0, 67, 0, 68] {
        return None;
    }
    let len = u16::from_be_bytes([*udp.get(4)?, *udp.get(5)?]) as usize;
    let m = udp.get(8..len)?;
    let ours = m.len() >= 240 && m[0] == 2 && m[4..8] == id && m[28..34] == mac[..];
    (ours && m[236..240] == [0x63, 0x82, 0x53, 0x63]).then_some(m)
}

/// Sends `message` until an answer of type `wanted` arrives.
fn ask<H: Hw>(card: &mut Mt7902<H>, message: &[u8], id: [u8; 4], wanted: u8) -> Result<Vec<u8>> {
    let mac = card.mac();
    for _ in 0..4 {
        card.send_ethernet(message)?;
        let end = card.hw.now_us() + 2_000_000;
        while card.hw.now_us() < end {
            let Some(e) = card.receive_ethernet() else {
                if card.connected().is_none() {
                    return Err("the connection was lost");
                }
                if card.hw.cancelled() {
                    return Err("stopped");
                }
                card.hw.delay_us(100);
                continue;
            };
            let Some(m) = parse(&e, &mac, id) else { continue };
            match option(m, 53) {
                Some([k]) if *k == wanted => return Ok(m.to_vec()),
                Some([NAK]) => return Err("the router refused to give us an address"),
                _ => {}
            }
        }
    }
    Err("the router did not give us an address")
}

pub fn request<H: Hw>(card: &mut Mt7902<H>) -> Result<Lease> {
    let (mac, mut id) = (card.mac(), [0; 4]);
    card.hw.random(&mut id);
    let offer = ask(card, &build(DISCOVER, mac, id, None), id, OFFER)?;
    let address: Ip = offer[16..20].try_into().map_err(|_| "bad offer")?;
    let server = ip_option(&offer, 54).ok_or("the router's offer was incomplete")?;
    let ack = ask(card, &build(REQUEST, mac, id, Some((address, server))), id, ACK)?;
    Ok(Lease {
        address: ack[16..20].try_into().map_err(|_| "bad answer")?,
        mask: ip_option(&ack, 1).unwrap_or([255, 255, 255, 0]),
        router: ip_option(&ack, 3),
        dns: ip_option(&ack, 6),
    })
}
