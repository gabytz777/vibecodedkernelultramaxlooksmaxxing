//! # timer.rs
//!
//! Drives the *Programmable Interval Timer* (PIT), the classic PC timer chip.
//!
//! The PIT is set up to fire an interrupt every 10 ms (100 Hz). The interrupt
//! handler in `interrupts.rs` calls [`tick`] once per interrupt, so the kernel
//! has a global monotonic *tick counter* that everything else (uptime, time,
//! date, process scheduling, blinking cursor) is built on.

use core::sync::atomic::{AtomicU64, Ordering};

/// The number of times the PIT fires per second.
pub const TICKS_PER_SECOND: u64 = 100;

/// Milliseconds per tick (1000 ms / 100 Hz).
pub const MILLIS_PER_TICK: u64 = 10;

/// The PIT's input clock frequency in Hz.
const PIT_FREQUENCY: u64 = 1_193_182;

/// The total number of ticks since the timer was initialized.
static TICKS: AtomicU64 = AtomicU64::new(0);

/// Sets up the PIT so that it interrupts `TICKS_PER_SECOND` times per second.
pub fn init() {
    // The PIT counts down from a reload value at 1.193 MHz. To get `f` Hz we
    // load `1_193_182 / f`.
    let divisor = (PIT_FREQUENCY / TICKS_PER_SECOND) as u16;

    // PIT command register (port 0x43): channel 0, lobyte then hibyte, mode
    // 3 (square wave), binary counting.
    use x86_64::instructions::port::Port;
    let mut command = Port::new(0x43);
    let mut channel0 = Port::new(0x40);
    unsafe {
        command.write(0x36u8);
        channel0.write(divisor as u8);
        channel0.write((divisor >> 8) as u8);
    }
}

/// Called from the timer interrupt handler. Increments the tick counter.
pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// Returns the number of ticks since boot.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Returns the number of seconds since boot (rounded down).
pub fn seconds() -> u64 {
    ticks() / TICKS_PER_SECOND
}

/// Returns the current time since boot as `(hours, minutes, seconds)`.
pub fn time_of_day() -> (u64, u64, u64) {
    let s = seconds();
    (s / 3600, (s % 3600) / 60, s % 60)
}

/// Formats the uptime as `HH:MM:SS`.
pub fn uptime_string() -> alloc::string::String {
    let (h, m, s) = time_of_day();
    alloc::format!("{h:02}:{m:02}:{s:02}")
}

/// Busy-waits (with the CPU halted) for the given number of milliseconds.
///
/// This is intended for the boot sequence and for short delays. Processes that
/// want to give up the CPU to other processes should use
/// [`crate::process::sleep`] instead.
pub fn sleep_ms(ms: u64) {
    let target = ticks() + ms / MILLIS_PER_TICK;
    while ticks() < target {
        x86_64::instructions::hlt();
    }
}

/// Microseconds from the CPU's timestamp counter; the PIT only ticks every
/// 10 ms. The first call measures the counter against the PIT, so interrupts
/// must be enabled.
pub fn now_us() -> u64 {
    static PER_US: spin::Once<u64> = spin::Once::new();
    let per_us = *PER_US.call_once(|| {
        const TICKS: u64 = 5;
        let edge = ticks();
        while ticks() == edge {
            core::hint::spin_loop();
        }
        let (tick, start) = (ticks(), tsc());
        while ticks() < tick + TICKS {
            core::hint::spin_loop();
        }
        ((tsc() - start) / (TICKS * MILLIS_PER_TICK * 1000)).max(1)
    });
    tsc() / per_us
}

/// The CPU's timestamp counter.
pub fn tsc() -> u64 {
    // SAFETY: every x86_64 CPU has this instruction.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Waits without giving up the CPU.
pub fn delay_us(us: u64) {
    let end = now_us() + us;
    while now_us() < end {
        core::hint::spin_loop();
    }
}
