//! # framebuffer.rs
//!
//! A minimal graphical framebuffer driver.
//!
//! The bootloader initializes a linear (VESA/VBE) framebuffer for us when the
//! machine boots in graphical mode. This module stores the framebuffer
//! metadata and provides low-level drawing primitives (pixels, rectangles and
//! 8x8 glyphs from the `font8x8` crate). The terminal (`terminal.rs`) builds
//! its text rendering on top of this.
//!
//! If the bootloader could not set up a framebuffer, the kernel falls back to
//! the VGA text mode driver (`vga.rs`).

use core::sync::atomic::{AtomicUsize, Ordering};

use bootloader_api::info::{FrameBufferInfo, PixelFormat};
use bootloader_api::BootInfo;
use font8x8::legacy::BASIC_LEGACY;
use spin::Once;

/// The width of a glyph cell in pixels.
pub const FONT_WIDTH: usize = 8;
/// The height of a glyph cell in pixels.
pub const FONT_HEIGHT: usize = 8;

/// Framebuffer metadata, kept in a `Once` because it is only available after
/// the bootloader hands it to us. The base address is stored as a plain
/// `usize` (not a raw pointer) so that the struct is `Send` + `Sync` and can
/// live in a static.
struct Framebuffer {
    base: usize,
    info: FrameBufferInfo,
}

/// Is the framebuffer present?
static PRESENT: AtomicUsize = AtomicUsize::new(0);
/// The framebuffer, if any.
static FRAMEBUFFER: Once<Framebuffer> = Once::new();

/// Extracts the framebuffer from `boot_info`, if present.
///
/// Returns `true` if a framebuffer is available, `false` otherwise.
pub fn init(boot_info: &'static mut BootInfo) -> bool {
    // Copy the (copy-able) `Optional<FrameBuffer>` out of the BootInfo; the
    // bootloader guarantees the framebuffer memory stays valid for the whole
    // kernel lifetime.
    let fb: Option<bootloader_api::info::FrameBuffer> =
        unsafe { core::ptr::read(&boot_info.framebuffer) }.into_option();
    match fb {
        Some(fb) => {
            let info = fb.info();
            let buffer = fb.into_buffer();
            FRAMEBUFFER.call_once(|| Framebuffer {
                base: buffer.as_ptr() as usize,
                info,
            });
            PRESENT.store(1, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// Returns `true` if a framebuffer is available.
pub fn is_present() -> bool {
    PRESENT.load(Ordering::Relaxed) == 1
}

/// The framebuffer width in pixels.
pub fn width() -> usize {
    fb().info.width
}

/// The framebuffer height in pixels.
pub fn height() -> usize {
    fb().info.height
}

/// The number of bytes occupied by one scanline.
fn pitch_bytes() -> usize {
    fb().info.stride * fb().info.bytes_per_pixel
}

fn fb() -> &'static Framebuffer {
    FRAMEBUFFER
        .get()
        .expect("framebuffer not initialized")
}

/// Writes a single pixel with the given RGB color.
pub fn put_pixel(x: usize, y: usize, r: u8, g: u8, b: u8) {
    let fb = fb();
    if x >= fb.info.width || y >= fb.info.height {
        return;
    }
    let index = y * pitch_bytes() + x * fb.info.bytes_per_pixel;
    unsafe {
        let ptr = (fb.base as *mut u8).add(index);
        match fb.info.pixel_format {
            PixelFormat::Rgb => {
                *ptr = r;
                *ptr.add(1) = g;
                *ptr.add(2) = b;
            }
            PixelFormat::Bgr => {
                *ptr = b;
                *ptr.add(1) = g;
                *ptr.add(2) = r;
            }
            PixelFormat::U8 => {
                *ptr = ((r as u32 + g as u32 + b as u32) / 3) as u8;
            }
            _ => {
                *ptr = r;
                *ptr.add(1) = g;
                *ptr.add(2) = b;
            }
        }
    }
}

/// Fills a rectangle with the given RGB color.
pub fn fill_rect(x: usize, y: usize, w: usize, h: usize, r: u8, g: u8, b: u8) {
    for row in y..(y + h) {
        for col in x..(x + w) {
            put_pixel(col, row, r, g, b);
        }
    }
}

/// Clears the whole screen to one color.
pub fn clear(r: u8, g: u8, b: u8) {
    fill_rect(0, 0, width(), height(), r, g, b);
}

/// Draws an 8x8 glyph at pixel position `(x, y)`.
///
/// `glyph` is a row of the `font8x8` font: each byte holds the 8 pixels of
/// that row, with bit 0 being the leftmost pixel. `fg` is the foreground
/// color (the glyph pixels), `bg` the background color.
pub fn draw_glyph(x: usize, y: usize, glyph: [u8; 8], fg: (u8, u8, u8), bg: (u8, u8, u8)) {
    for row in 0..FONT_HEIGHT {
        let bits = glyph[row];
        for col in 0..FONT_WIDTH {
            let color = if bits & (1 << col) != 0 { fg } else { bg };
            put_pixel(x + col, y + row, color.0, color.1, color.2);
        }
    }
}

/// Draws the character `ch` at cell position `(col, row)`, using an 8x8 cell.
pub fn draw_char(col: usize, row: usize, ch: char, fg: (u8, u8, u8), bg: (u8, u8, u8)) {
    let idx = (ch as usize) & 0x7F;
    let glyph = BASIC_LEGACY[idx];
    draw_glyph(col * FONT_WIDTH, row * FONT_HEIGHT, glyph, fg, bg);
}

/// Number of character columns the framebuffer can display.
pub fn char_cols() -> usize {
    width() / FONT_WIDTH
}

/// Number of character rows the framebuffer can display.
pub fn char_rows() -> usize {
    height() / FONT_HEIGHT
}
