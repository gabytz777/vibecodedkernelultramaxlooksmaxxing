//! # vga.rs
//!
//! Driver for the classic *VGA text mode* framebuffer at physical address
//! `0xB8000`.
//!
//! In text mode the VGA hardware interprets the memory at `0xB8000` as a grid
//! of `80 x 25` cells. Each cell consists of two bytes:
//!
//! - byte 0: the ASCII character
//! - byte 1: the attribute byte (foreground color in the low nibble,
//!   background color in the high nibble, with a blink bit).
//!
//! **Note:** when the `bootloader` crate is used it switches the display into
//! a graphics mode and hands the kernel a linear *pixel* framebuffer (see
//! [`crate::framebuffer`]). Writing to `0xB8000` is then harmless but not
//! visible. This driver is kept for educational purposes and as a fallback for
//! hardware/kernels that keep the BIOS text mode active.

use core::fmt::{self, Write};
use spin::Mutex;

/// Physical address of the VGA text buffer.
const VGA_BUFFER_ADDR: usize = 0xB8000;

/// Number of columns of the text screen.
pub const WIDTH: usize = 80;
/// Number of rows of the text screen.
pub const HEIGHT: usize = 25;

/// A single text cell: a character plus its color attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct ScreenChar {
    ascii_character: u8,
    color_code: ColorCode,
}

/// The text buffer viewed as a 2D array of cells.
#[repr(transparent)]
struct Buffer {
    chars: [[ScreenChar; WIDTH]; HEIGHT],
}

/// A text-mode cursor position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Position {
    row: usize,
    column: usize,
}

/// The 16 standard VGA colors.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VgaColor {
    Black = 0,
    Blue = 1,
    Green = 2,
    Cyan = 3,
    Red = 4,
    Magenta = 5,
    Brown = 6,
    LightGray = 7,
    DarkGray = 8,
    LightBlue = 9,
    LightGreen = 10,
    LightCyan = 11,
    LightRed = 12,
    Pink = 13,
    Yellow = 14,
    White = 15,
}

impl VgaColor {
    /// Converts a raw 0-15 index into a `VgaColor`.
    pub(crate) const fn from_u8(value: u8) -> VgaColor {
        match value & 0x0F {
            0 => VgaColor::Black,
            1 => VgaColor::Blue,
            2 => VgaColor::Green,
            3 => VgaColor::Cyan,
            4 => VgaColor::Red,
            5 => VgaColor::Magenta,
            6 => VgaColor::Brown,
            7 => VgaColor::LightGray,
            8 => VgaColor::DarkGray,
            9 => VgaColor::LightBlue,
            10 => VgaColor::LightGreen,
            11 => VgaColor::LightCyan,
            12 => VgaColor::LightRed,
            13 => VgaColor::Pink,
            14 => VgaColor::Yellow,
            _ => VgaColor::White,
        }
    }
}

/// A VGA color pair (foreground + background) packed into an attribute byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ColorCode(u8);

impl ColorCode {
    const fn new(foreground: VgaColor, background: VgaColor) -> ColorCode {
        ColorCode((background as u8) << 4 | (foreground as u8))
    }
}

/// The VGA text writer. It is stored in a `Mutex` because it may be accessed
/// from the `vga_print!` macros on several code paths.
///
/// The writer only keeps the *address* of the text buffer, which allows it to
/// be constructed in a `const` context (required for the `static` below).
struct VgaWriter {
    column_position: usize,
    color_code: ColorCode,
    buffer_addr: usize,
}

impl VgaWriter {
    /// Creates a writer that references the text buffer.
    const fn new() -> VgaWriter {
        VgaWriter {
            column_position: 0,
            color_code: ColorCode::new(VgaColor::LightGray, VgaColor::Black),
            buffer_addr: VGA_BUFFER_ADDR,
        }
    }

    /// Returns a reference to the VGA text buffer.
    ///
    /// Safety: `VGA_BUFFER_ADDR` is the well-known VGA text buffer address and
    /// is identity-mapped by `crate::paging::init`.
    fn buffer(&mut self) -> &'static mut Buffer {
        unsafe { &mut *(self.buffer_addr as *mut Buffer) }
    }

    /// Writes a byte, handling newlines and scrolling.
    fn write_byte(&mut self, byte: u8) {
        match byte {
            b'\n' => self.new_line(),
            b'\r' => self.column_position = 0,
            byte => {
                if self.column_position >= WIDTH {
                    self.new_line();
                }
                let row = HEIGHT - 1;
                let column = self.column_position;
                let color_code = self.color_code;
                self.buffer().chars[row][column] = ScreenChar {
                    ascii_character: byte,
                    color_code,
                };
                self.column_position += 1;
            }
        }
    }

    /// Advances to the next row, scrolling if already at the bottom.
    fn new_line(&mut self) {
        let buffer = self.buffer();
        for row in 1..HEIGHT {
            for col in 0..WIDTH {
                let character = buffer.chars[row][col];
                buffer.chars[row - 1][col] = character;
            }
        }
        let color_code = self.color_code;
        let blank = ScreenChar {
            ascii_character: b' ',
            color_code,
        };
        for col in 0..WIDTH {
            buffer.chars[HEIGHT - 1][col] = blank;
        }
        self.column_position = 0;
    }

    /// Fills a row with blank (space) cells.
    fn clear_row(&mut self, row: usize) {
        let blank = ScreenChar {
            ascii_character: b' ',
            color_code: self.color_code,
        };
        for col in 0..WIDTH {
            self.buffer().chars[row][col] = blank;
        }
    }

    /// Clears the whole screen.
    fn clear(&mut self) {
        for row in 0..HEIGHT {
            self.clear_row(row);
        }
        self.column_position = 0;
    }

    /// Updates the hardware text cursor (via the VGA control registers).
    fn set_cursor(&mut self, row: usize, column: usize) {
        let position = row * WIDTH + column;
        // Port 0x3D4/0x3D5: cursor location registers.
        use x86_64::instructions::port::Port;
        let mut index_port = Port::new(0x3D4);
        let mut data_port = Port::new(0x3D5);
        unsafe {
            index_port.write(0x0Fu8);
            data_port.write((position & 0xFF) as u8);
            index_port.write(0x0Eu8);
            data_port.write(((position >> 8) & 0xFF) as u8);
        }
    }

    /// Writes a string, honoring the current cursor position.
    fn write_str_impl(&mut self, s: &str) {
        for byte in s.bytes() {
            match byte {
                // Printable ASCII and newline.
                0x20..=0x7e | b'\n' | b'\r' => self.write_byte(byte),
                // Anything else becomes a placeholder.
                _ => self.write_byte(0xfe),
            }
        }
        self.set_cursor(HEIGHT - 1, self.column_position);
    }
}

impl Write for VgaWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_str_impl(s);
        Ok(())
    }
}

/// The global VGA writer.
static VGA_WRITER: Mutex<VgaWriter> = Mutex::new(VgaWriter::new());

/// Initializes the VGA text console (clears the screen).
pub fn init() {
    VGA_WRITER.lock().clear();
}

/// Clears the VGA text screen.
pub fn clear() {
    VGA_WRITER.lock().clear();
}

/// Writes a single character cell at a fixed position with the given colors.
///
/// The `fg` and `bg` parameters are VGA color indices (0-15). This function is
/// used by `terminal.rs` as the text-mode backend.
pub fn write_char_at(row: usize, col: usize, ch: char, fg: u8, bg: u8) {
    if row >= HEIGHT || col >= WIDTH {
        return;
    }
    let mut writer = VGA_WRITER.lock();
    let buffer = writer.buffer();
    buffer.chars[row][col] = ScreenChar {
        ascii_character: if ch.is_ascii() { ch as u8 } else { 0xFE },
        color_code: ColorCode::new(
            VgaColor::from_u8(fg & 0x0F),
            VgaColor::from_u8(bg & 0x0F),
        ),
    };
}

/// Prints a formatted string to the VGA text console.
#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    use fmt::Write;
    let _ = VGA_WRITER.lock().write_fmt(args);
}

/// Prints a formatted string to the VGA text console.
#[macro_export]
macro_rules! vga_print {
    ($($arg:tt)*) => {
        $crate::vga::_print(format_args!($($arg)*))
    };
}

/// Prints a formatted string followed by a newline to the VGA text console.
#[macro_export]
macro_rules! vga_println {
    () => {
        $crate::vga_print!("\n")
    };
    ($($arg:tt)*) => {
        $crate::vga_print!("{}\n", format_args!($($arg)*))
    };
}
