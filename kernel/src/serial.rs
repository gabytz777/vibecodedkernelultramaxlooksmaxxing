//! # serial.rs
//!
//! Driver for the first serial port (COM1, I/O port `0x3F8`) based on the
//! 16550 UART chip.
//!
//! The serial port is the *debug console* of the kernel: it works before the
//! framebuffer is initialized, and it is the only output channel that is
//! available on hardware without a screen (or when QEMU is started with
//! `-serial stdio` / `-serial mon:stdio`).
//!
//! This module also keeps a small ring of the most recent log lines so that
//! the `dmesg` shell command can display them.

use core::fmt::{self, Write};
use spin::Mutex;
use uart_16550::SerialPort;

use alloc::string::ToString;

/// The global serial port. The `new` constructor is `const`, so we can create
/// it as a static even though the port hardware only gets configured by
/// [`init`].
static SERIAL: Mutex<SerialPort> = Mutex::new(unsafe { SerialPort::new(0x3F8) });

/// Number of log lines kept in memory for the `dmesg` command.
const LOG_CAPACITY: usize = 300;

/// In-memory ring of recent log messages.
static LOG: Mutex<alloc::vec::Vec<alloc::string::String>> =
    Mutex::new(alloc::vec::Vec::new());

/// Configures the UART (baud rate, line format, FIFO).
pub fn init() {
    SERIAL.lock().init();
}

/// Writes a single byte to the serial port.
pub fn write_byte(byte: u8) {
    // `send` blocks until the transmit-hold register is empty.
    unsafe {
        SERIAL.lock().send(byte);
    }
}

/// Writes a string to the serial port.
pub fn write_str(s: &str) {
    for byte in s.bytes() {
        write_byte(byte);
    }
}

/// Writes a string to the serial port but never blocks on the lock: if the
/// lock is held (e.g. we panicked inside a locked section) the port is written
/// directly. This function is meant for panic messages.
pub fn write_str_panic(s: &str) {
    if let Some(mut guard) = SERIAL.try_lock() {
        let _ = guard.write_str(s);
    } else {
        // The lock is held; fall back to direct port writes via a fresh
        // (unconfigured) port object.
        let mut port = unsafe { SerialPort::new(0x3F8) };
        let _ = port.write_str(s);
    }
}

/// Appends a line to the in-memory log and echoes it to the serial port.
/// Safe to call from any non-interrupt context.
pub fn log(message: &str) {
    if let Some(mut log) = LOG.try_lock() {
        log.push(message.to_string());
        while log.len() > LOG_CAPACITY {
            log.remove(0);
        }
    }
    crate::serial_println!("{message}");
}

/// Returns a copy of all stored log lines.
pub fn get_logs() -> alloc::vec::Vec<alloc::string::String> {
    LOG.lock().clone()
}

/// Clears the in-memory log (does not clear the serial output).
pub fn clear_logs() {
    LOG.lock().clear();
}

/// Prints a panic message through the *panic-safe* serial path.
pub fn print_panic(info: &core::panic::PanicInfo) {
    write_str_panic("PANIC: ");
    write_str_panic(&info.to_string());
    write_str_panic("\r\n");
}

/// A tiny `fmt::Write` adapter over the serial port, used by the macros below.
struct SerialWriter;

impl Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write_str(s);
        Ok(())
    }
}

/// Formats and prints to the serial console.
#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    let _ = SerialWriter.write_fmt(args);
}

/// Prints a formatted string to the serial console.
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {
        $crate::serial::_print(format_args!($($arg)*))
    };
}

/// Prints a formatted string followed by a newline to the serial console.
#[macro_export]
macro_rules! serial_println {
    () => {
        $crate::serial_print!("\r\n")
    };
    ($($arg:tt)*) => {
        $crate::serial_print!("{}\r\n", format_args!($($arg)*))
    };
}

/// Logs a message to both the serial console and the in-memory log used by
/// `dmesg`.
#[macro_export]
macro_rules! klog {
    ($($arg:tt)*) => {
        $crate::serial::log(&alloc::format!($($arg)*))
    };
}
