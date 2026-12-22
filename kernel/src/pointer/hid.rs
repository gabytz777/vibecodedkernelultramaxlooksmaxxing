//! Reads HID report descriptors, which tell where a mouse puts its buttons and
//! its movement (USB HID 1.11, 6.2.2). USB mice and I2C touchpads both have
//! one.

use alloc::vec::Vec;

/// A field in a report: where it starts and how long it is, in bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub at: usize,
    pub bits: usize,
}

impl Field {
    fn read(&self, report: &[u8]) -> Option<i32> {
        if self.at + self.bits > report.len() * 8 {
            return None;
        }
        let bit = |i: usize| (report[i / 8] >> (i % 8) & 1) as u32;
        let raw = (0..self.bits).fold(0, |v, i| v | bit(self.at + i) << i);
        // Extend the sign.
        let unused = 32 - self.bits as u32;
        Some((raw << unused) as i32 >> unused)
    }
}

/// How a mouse reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseLayout {
    /// The first byte of a report, if the device has several kinds.
    pub id: Option<u8>,
    pub x: Field,
    pub y: Field,
    pub left: Option<Field>,
    pub right: Option<Field>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Movement {
    pub dx: i32,
    pub dy: i32,
    pub left: bool,
    pub right: bool,
}

impl MouseLayout {
    /// Decodes a report. `None` if it is of another kind or too short.
    pub fn decode(&self, report: &[u8]) -> Option<Movement> {
        if self.id.is_some_and(|id| report.first() != Some(&id)) {
            return None;
        }
        let pressed = |f: &Option<Field>| f.and_then(|f| f.read(report)).is_some_and(|v| v != 0);
        Some(Movement {
            dx: self.x.read(report)?,
            dy: self.y.read(report)?,
            left: pressed(&self.left),
            right: pressed(&self.right),
        })
    }

    /// Finds the mouse in a report descriptor.
    pub fn parse(descriptor: &[u8]) -> Option<MouseLayout> {
        const MOUSE: u32 = 0x1_0002;
        const X: u32 = 0x1_0030;
        const Y: u32 = 0x1_0031;
        const BUTTONS: u32 = 0x9_0000;

        let (mut page, mut size, mut count, mut id) = (0u32, 0usize, 0usize, None);
        let mut usages: Vec<u32> = Vec::new();
        let (mut first, mut depth, mut mouse_depth) = (0u32, 0u32, None);
        // How many bits each kind of report has so far.
        let mut used: Vec<(Option<u8>, usize)> = Vec::new();
        // For each kind: X, Y, left button, right button.
        let mut found: Vec<(Option<u8>, [Option<Field>; 4])> = Vec::new();

        let mut rest = descriptor;
        while let [head, tail @ ..] = rest {
            if *head == 0xfe {
                // A long item. Nobody uses them.
                rest = tail.get(2 + *tail.first()? as usize..)?;
                continue;
            }
            let len = [0, 1, 2, 4][(head & 3) as usize];
            let data = tail.get(..len)?;
            rest = &tail[len..];
            let value = data.iter().rev().fold(0u32, |v, b| v << 8 | *b as u32);
            // A usage with four bytes brings its own page.
            let usage = if len == 4 { value } else { page << 16 | value };
            match head & 0xfc {
                0x04 => page = value,
                0x74 => size = value as usize,
                0x94 => count = value as usize,
                0x84 => id = Some(value as u8),
                0x08 if usages.len() < 256 => usages.push(usage),
                0x18 => first = usage,
                0x28 => {
                    let last = usage.min(first.saturating_add(255));
                    usages.extend((first..=last).take(256 - usages.len().min(256)));
                }
                0xa0 => {
                    depth += 1;
                    if value == 1 && usages.first() == Some(&MOUSE) {
                        mouse_depth = mouse_depth.or(Some(depth));
                    }
                    usages.clear();
                }
                0xc0 => {
                    if mouse_depth == Some(depth) {
                        mouse_depth = None;
                    }
                    depth = depth.saturating_sub(1);
                    usages.clear();
                }
                0x80 => {
                    // Input. Bit 0: constant, bit 1: one value per field, bit
                    // 2: relative.
                    if !used.iter().any(|u| u.0 == id) {
                        used.push((id, if id.is_some() { 8 } else { 0 }));
                    }
                    let start = &mut used.iter_mut().find(|u| u.0 == id)?.1;
                    if size > 1024 || count > 4096 {
                        return None;
                    }
                    if mouse_depth.is_some() && value & 3 == 2 && (1..=32).contains(&size) {
                        if !found.iter().any(|f| f.0 == id) {
                            found.push((id, [None; 4]));
                        }
                        let fields = &mut found.iter_mut().find(|f| f.0 == id)?.1;
                        for i in 0..count.min(256) {
                            // The last usage also counts for what follows.
                            let slot = match usages.get(i).or(usages.last()) {
                                Some(&X) if value & 4 != 0 => 0,
                                Some(&Y) if value & 4 != 0 => 1,
                                Some(&u) if u == BUTTONS + 1 => 2,
                                Some(&u) if u == BUTTONS + 2 => 3,
                                _ => continue,
                            };
                            let field = Field { at: *start + i * size, bits: size };
                            fields[slot].get_or_insert(field);
                        }
                    }
                    *start += size * count;
                    usages.clear();
                }
                // Outputs and features also use up the usages.
                0x90 | 0xb0 => usages.clear(),
                _ => {}
            }
        }
        found.into_iter().find_map(|(id, [x, y, left, right])| {
            Some(MouseLayout { id, x: x?, y: y?, left, right })
        })
    }
}
