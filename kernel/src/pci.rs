//! # pci.rs
//!
//! Access to PCI configuration space through the legacy ports 0xCF8/0xCFC.

use alloc::vec::Vec;
use core::fmt;
use x86_64::instructions::port::Port;

/// Where a device sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:02x}:{:02x}.{}", self.bus, self.device, self.function)
    }
}

fn select(a: Address, offset: u8) {
    let v = 1 << 31
        | (a.bus as u32) << 16
        | (a.device as u32) << 11
        | (a.function as u32) << 8
        | (offset as u32 & 0xfc);
    // SAFETY: selects a configuration register, with no other effect.
    unsafe { Port::new(0xcf8).write(v) }
}

pub fn read(a: Address, offset: u8) -> u32 {
    select(a, offset);
    // SAFETY: reads the selected configuration register.
    unsafe { Port::new(0xcfc).read() }
}

/// Only for registers of a device that the caller drives.
pub fn write(a: Address, offset: u8, value: u32) {
    select(a, offset);
    // SAFETY: the caller owns the device.
    unsafe { Port::new(0xcfc).write(value) }
}

/// All devices, on any bus, for which `wanted` holds.
pub fn find(wanted: impl Fn(Address) -> bool) -> Vec<Address> {
    let mut found = Vec::new();
    for bus in 0..=255 {
        for device in 0..32 {
            let first = Address { bus, device, function: 0 };
            if read(first, 0) as u16 == 0xffff {
                continue;
            }
            let multi = read(first, 0x0c) >> 23 & 1 != 0;
            for function in 0..if multi { 8 } else { 1 } {
                let a = Address { function, ..first };
                if read(a, 0) as u16 != 0xffff && wanted(a) {
                    found.push(a);
                }
            }
        }
    }
    found
}

/// The physical address of the registers behind the first base address.
pub fn memory_bar(a: Address) -> Option<u64> {
    let bar = read(a, 0x10);
    let mut base = (bar & !15) as u64;
    if bar >> 1 & 3 == 2 {
        base |= (read(a, 0x14) as u64) << 32;
    }
    (bar & 1 == 0 && base != 0).then_some(base)
}
