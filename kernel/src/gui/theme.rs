//! # gui/theme.rs
//!
//! The "win9x-inspired" design language used by the Nova-style GUI toolkit.
//!
//! All drawing is done straight into the kernel framebuffer through the
//! `crate::framebuffer` module. The theme provides the classic 16-color-ish
//! Windows 95/98 palette, a 3D bevel primitive (raised / sunken panels) and
//! pixel-positioned 8x8 glyph text so that widgets can place text anywhere
//! (the terminal only knows character cells).

use font8x8::legacy::BASIC_LEGACY;

use crate::framebuffer as fb;

/// An opaque RGB color.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Color(pub u8, pub u8, pub u8);

// --- The classic win9x palette ---------------------------------------------

/// The desktop background teal.
pub const DESKTOP: Color = Color(0x00, 0x80, 0x80);
/// Standard button / dialog face.
pub const FACE: Color = Color(0xC0, 0xC0, 0xC0);
/// Button highlight (top/left bevels, editable surfaces).
pub const LIGHT: Color = Color(0xFF, 0xFF, 0xFF);
/// Button shadow (bottom/right inner bevel).
pub const SHADOW: Color = Color(0x80, 0x80, 0x80);
/// Dark outline (bottom/right outer bevel).
pub const DARK: Color = Color(0x40, 0x40, 0x40);
/// Black text / borders.
pub const BLACK: Color = Color(0x00, 0x00, 0x00);
/// Pure white.
pub const WHITE: Color = Color(0xFF, 0xFF, 0xFF);
/// Active title bar navy.
pub const TITLE_ACTIVE: Color = Color(0x00, 0x00, 0x80);
/// Inactive title bar gray.
pub const TITLE_INACTIVE: Color = Color(0x80, 0x80, 0x80);
/// Red (close button).
pub const RED: Color = Color(0xC0, 0x00, 0x00);

/// Width of a glyph cell in pixels.
pub const FONT_W: usize = 8;
/// Height of a glyph cell in pixels.
pub const FONT_H: usize = 8;

/// Fills a rectangle.
pub fn fill(x: usize, y: usize, w: usize, h: usize, c: Color) {
    fb::fill_rect(x, y, w, h, c.0, c.1, c.2);
}

/// Draws a 3D beveled border around a `w x h` rectangle at `(x, y)`.
///
/// A *raised* panel has light bevels on the top/left and dark bevels on the
/// bottom/right; a *sunken* panel is inverted. The interior is filled with
/// `FACE`.
pub fn draw_bevel(x: usize, y: usize, w: usize, h: usize, raised: bool) {
    let (hi1, hi2, lo2, lo1) = if raised {
        (LIGHT, FACE, SHADOW, DARK)
    } else {
        (SHADOW, DARK, FACE, LIGHT)
    };
    // Top and bottom edges.
    fill(x, y, w, 1, hi1);
    fill(x, y + 1, w.saturating_sub(2), 1, hi2);
    fill(x, y + h - 1, w, 1, lo1);
    fill(x + 1, y + h - 2, w.saturating_sub(2), 1, lo2);
    // Left and right edges.
    fill(x, y, 1, h, hi1);
    fill(x + 1, y + 1, 1, h.saturating_sub(2), hi2);
    fill(x + w - 1, y, 1, h, lo1);
    fill(x + w - 2, y + 1, 1, h.saturating_sub(2), lo2);
}

/// Draws `s` at pixel position `(x, y)` in the given color on a transparent
/// background (the background pixels are left untouched).
pub fn draw_text(x: usize, y: usize, s: &str, c: Color) {
    let mut cx = x;
    for ch in s.chars() {
        let idx = (ch as usize) & 0x7F;
        let glyph = BASIC_LEGACY[idx];
        for row in 0..FONT_H {
            let bits = glyph[row];
            for col in 0..FONT_W {
                if bits & (1 << col) != 0 {
                    fb::put_pixel(cx + col, y + row, c.0, c.1, c.2);
                }
            }
        }
        cx += FONT_W;
    }
}

/// Width in pixels of `s` when drawn with the 8x8 font.
pub fn text_width(s: &str) -> usize {
    s.chars().count() * FONT_W
}

/// Draws a single character scaled by `scale` (each font pixel becomes a
/// `scale x scale` block). Used for big headings such as the browser logo.
pub fn draw_char_scaled(ch: char, x: usize, y: usize, c: Color, scale: usize) {
    let idx = (ch as usize) & 0x7F;
    let glyph = BASIC_LEGACY[idx];
    for row in 0..FONT_H {
        let bits = glyph[row];
        for col in 0..FONT_W {
            if bits & (1 << col) != 0 {
                for dy in 0..scale {
                    for dx in 0..scale {
                        fb::put_pixel(x + col * scale + dx, y + row * scale + dy, c.0, c.1, c.2);
                    }
                }
            }
        }
    }
}

/// Draws `s` scaled by `scale` (see [`draw_char_scaled`]).
pub fn draw_text_scaled(s: &str, x: usize, y: usize, c: Color, scale: usize) {
    let mut cx = x;
    for ch in s.chars() {
        draw_char_scaled(ch, cx, y, c, scale);
        cx += FONT_W * scale;
    }
}

/// Draws a 1px line from `(x0, y0)` to `(x1, y1)` (Bresenham). Used for the
/// checkbox checkmark and other tiny details.
pub fn draw_line(x0: isize, y0: isize, x1: isize, y1: isize, c: Color) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let (mut x, mut y) = (x0, y0);
    loop {
        if x >= 0 && y >= 0 {
            fb::put_pixel(x as usize, y as usize, c.0, c.1, c.2);
        }
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}
