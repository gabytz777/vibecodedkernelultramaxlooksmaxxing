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

// Optional clip rectangle (x, y, w, h). When `CLIP_ON` is non-zero, every
// pixel written outside the rectangle is silently dropped. The GUI uses this
// to keep widget content inside a window's client area while it is resized.
static CLIP_ON: AtomicUsize = AtomicUsize::new(0);
static CLIP_X: AtomicUsize = AtomicUsize::new(0);
static CLIP_Y: AtomicUsize = AtomicUsize::new(0);
static CLIP_W: AtomicUsize = AtomicUsize::new(0);
static CLIP_H: AtomicUsize = AtomicUsize::new(0);

/// Restricts drawing to the rectangle `(x, y, w, h)`. Call [`clear_clip`] to
/// lift the restriction.
pub fn set_clip(x: usize, y: usize, w: usize, h: usize) {
    CLIP_X.store(x, Ordering::Relaxed);
    CLIP_Y.store(y, Ordering::Relaxed);
    CLIP_W.store(w, Ordering::Relaxed);
    CLIP_H.store(h, Ordering::Relaxed);
    CLIP_ON.store(1, Ordering::Relaxed);
}

/// Removes any active clip region (all of the framebuffer is drawable again).
pub fn clear_clip() {
    CLIP_ON.store(0, Ordering::Relaxed);
}

/// Returns the active clip region, or `None` when no clipping is in effect.
fn clip_region() -> Option<(usize, usize, usize, usize)> {
    if CLIP_ON.load(Ordering::Relaxed) == 0 {
        return None;
    }
    Some((
        CLIP_X.load(Ordering::Relaxed),
        CLIP_Y.load(Ordering::Relaxed),
        CLIP_W.load(Ordering::Relaxed),
        CLIP_H.load(Ordering::Relaxed),
    ))
}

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
    if let Some((cx, cy, cw, ch)) = clip_region() {
        if x < cx || y < cy || x >= cx + cw || y >= cy + ch {
            return;
        }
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
    let fb = fb();
    if x >= fb.info.width || y >= fb.info.height {
        return;
    }
    let mut w = w.min(fb.info.width - x);
    let mut h = h.min(fb.info.height - y);
    let (fx, fy) = if let Some((cx, cy, cw, ch)) = clip_region() {
        let x0 = x.max(cx);
        let y0 = y.max(cy);
        let x1 = (x + w).min(cx + cw);
        let y1 = (y + h).min(cy + ch);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        w = x1 - x0;
        h = y1 - y0;
        (x0, y0)
    } else {
        (x, y)
    };
    if w == 0 || h == 0 {
        return;
    }
    let bpp = fb.info.bytes_per_pixel;
    let stride = pitch_bytes();
    for row in fy..(fy + h) {
        let mut ptr = unsafe { (fb.base as *mut u8).add(row * stride + fx * bpp) };
        for _ in 0..w {
            unsafe {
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
            ptr = unsafe { ptr.add(bpp) };
        }
    }
}

/// Clears the whole screen to one color.
pub fn clear(r: u8, g: u8, b: u8) {
    fill_rect(0, 0, width(), height(), r, g, b);
}

/// Copies an `w x h` block of RGB pixels (3 bytes per pixel, row-major) into
/// the framebuffer at `(dst_x, dst_y)`, converting to the framebuffer's pixel
/// format. Used for embedded images like the desktop wallpaper.
pub fn blit_rgb(dst_x: usize, dst_y: usize, w: usize, h: usize, rgb: &[u8]) {
    let fb = fb();
    if dst_x >= fb.info.width || dst_y >= fb.info.height {
        return;
    }
    let w = w.min(fb.info.width - dst_x);
    let h = h.min(fb.info.height - dst_y);
    if w == 0 || h == 0 {
        return;
    }
    let bpp = fb.info.bytes_per_pixel;
    let stride = pitch_bytes();
    let format = fb.info.pixel_format;
    for row in 0..h {
        let src = &rgb[row * w * 3..(row + 1) * w * 3];
        let mut ptr = unsafe { (fb.base as *mut u8).add((dst_y + row) * stride + dst_x * bpp) };
        for px in src.chunks_exact(3) {
            let (r, g, b) = (px[0], px[1], px[2]);
            unsafe {
                match format {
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
            ptr = unsafe { ptr.add(bpp) };
        }
    }
}

/// Copies the `w x h` rectangle at `(x, y)` from the framebuffer into `out`
/// as RGB888 pixels (row-major), clipping to the visible area. `out` must be
/// at least `w*h*3` bytes. Used to snapshot the desktop so the mouse cursor
/// can be erased without a full redraw.
pub fn read_rgb(x: usize, y: usize, w: usize, h: usize, out: &mut [u8]) {
    let fb = fb();
    if x >= fb.info.width || y >= fb.info.height {
        return;
    }
    let w = w.min(fb.info.width - x);
    let h = h.min(fb.info.height - y);
    let bpp = fb.info.bytes_per_pixel;
    let stride = pitch_bytes();
    let format = fb.info.pixel_format;
    for row in 0..h {
        let mut ptr = unsafe { (fb.base as *mut u8).add((y + row) * stride + x * bpp) };
        let dst = &mut out[row * w * 3..(row + 1) * w * 3];
        let mut i = 0;
        for _ in 0..w {
            let (r, g, b) = unsafe {
                match format {
                    PixelFormat::Rgb => (*ptr, *ptr.add(1), *ptr.add(2)),
                    PixelFormat::Bgr => (*ptr.add(2), *ptr.add(1), *ptr),
                    PixelFormat::U8 => {
                        let v = *ptr;
                        (v, v, v)
                    }
                    _ => (*ptr, *ptr.add(1), *ptr.add(2)),
                }
            };
            dst[i] = r;
            dst[i + 1] = g;
            dst[i + 2] = b;
            i += 3;
            ptr = unsafe { ptr.add(bpp) };
        }
    }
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

/// Returns the 8x8 glyph bitmap for `ch` (for drawing with custom colors).
pub fn glyph(ch: char) -> [u8; 8] {
    let idx = (ch as usize) & 0x7F;
    BASIC_LEGACY[idx]
}

/// Number of character columns the framebuffer can display.
pub fn char_cols() -> usize {
    width() / FONT_WIDTH
}

/// Number of character rows the framebuffer can display.
pub fn char_rows() -> usize {
    height() / FONT_HEIGHT
}
