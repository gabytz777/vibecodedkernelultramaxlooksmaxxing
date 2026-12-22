//! # terminal.rs
//!
//! The interactive console that the shell runs on.
//!
//! The terminal keeps an in-memory model of the screen: a two-dimensional grid
//! of colored cells. It renders that model either to the graphical framebuffer
//! (`framebuffer.rs`) or, when no framebuffer is available, to the VGA text
//! buffer (`vga.rs`).
//!
//! ## Features
//!
//! - text with per-character colors (`kprint!` / `kprintln!`)
//! - automatic line wrapping and scrolling
//! - scrollback: the last `SCROLLBACK_LINES` output lines can be reviewed with
//!   the page-up / page-down keys
//! - a blinking cursor
//! - `read_line`: a full line editor with left/right/home/end movement,
//!   backspace/delete, command history (up/down), Ctrl+L to clear and
//!   tab-completion via a configurable completion hook.

use core::fmt;
use spin::Mutex;

use crate::alloc::string::{String, ToString};
use crate::alloc::vec;
use crate::alloc::vec::Vec;
use crate::keyboard::{KeyEvent, KeyKind};

/// Number of colors in the palette (the 16 classic VGA colors).
const PALETTE: [(u8, u8, u8); 16] = [
    (0x00, 0x00, 0x00), // 0 black
    (0x00, 0x00, 0xAA), // 1 blue
    (0x00, 0xAA, 0x00), // 2 green
    (0x00, 0xAA, 0xAA), // 3 cyan
    (0xAA, 0x00, 0x00), // 4 red
    (0xAA, 0x00, 0xAA), // 5 magenta
    (0xAA, 0x55, 0x00), // 6 brown
    (0xAA, 0xAA, 0xAA), // 7 light gray
    (0x55, 0x55, 0x55), // 8 dark gray
    (0x55, 0x55, 0xFF), // 9 light blue
    (0x55, 0xFF, 0x55), // 10 light green
    (0x55, 0xFF, 0xFF), // 11 light cyan
    (0xFF, 0x55, 0x55), // 12 light red
    (0xFF, 0x55, 0xFF), // 13 light magenta
    (0xFF, 0xFF, 0x55), // 14 yellow
    (0xFF, 0xFF, 0xFF), // 15 white
];

/// How many output lines are kept for scrolling back.
const SCROLLBACK_LINES: usize = 200;
/// Maximum number of command history entries.
const HISTORY_MAX: usize = 100;

/// A single character cell on the screen.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Cell {
    ch: char,
    fg: u8,
    bg: u8,
}

impl Cell {
    const fn blank() -> Self {
        Cell {
            ch: ' ',
            fg: 7,
            bg: 0,
        }
    }
}

/// The completion hook: given the current word, return possible completions.
type CompletionHook = fn(&str) -> Vec<alloc::string::String>;

/// The terminal state.
pub struct Terminal {
    cols: usize,
    rows: usize,
    /// All lines ever rendered; the last entry is the "current" line.
    /// Lines beyond the visible window are scrollback.
    lines: Vec<Vec<Cell>>,
    /// Where the cursor is on the current line.
    cursor_x: usize,
    /// How many lines the view is scrolled up from the bottom.
    view_offset: usize,
    /// Current foreground color index.
    fg: u8,
    /// Current background color index.
    bg: u8,
    /// Whether the cursor is drawn at all.
    cursor_visible: bool,
    /// The blinking phase of the cursor.
    cursor_on: bool,
    /// True once `init` has run.
    initialized: bool,
    /// Command history for `read_line`.
    history: Vec<alloc::string::String>,
    /// The history index being browsed (-1 means "new line").
    hist_index: isize,
    /// The current completion hook.
    completion: Option<CompletionHook>,
}

impl Terminal {
    const fn new() -> Self {
        Terminal {
            cols: 80,
            rows: 25,
            lines: Vec::new(),
            cursor_x: 0,
            view_offset: 0,
            fg: 7,
            bg: 0,
            cursor_visible: true,
            cursor_on: true,
            initialized: false,
            history: Vec::new(),
            hist_index: -1,
            completion: None,
        }
    }

    /// Appends a single character at the cursor.
    fn put_char(&mut self, ch: char) {
        if self.lines.is_empty() {
            self.lines.push(vec![Cell::blank(); self.cols]);
        }
        let line = self.lines.last_mut().unwrap();
        if self.cursor_x < self.cols {
            line[self.cursor_x] = Cell {
                ch,
                fg: self.fg,
                bg: self.bg,
            };
        }
        self.cursor_x += 1;
        if self.cursor_x >= self.cols {
            self.newline();
        }
    }

    /// Moves to the beginning of a fresh line, scrolling if necessary.
    fn newline(&mut self) {
        self.lines.push(vec![Cell::blank(); self.cols]);
        while self.lines.len() > self.rows + SCROLLBACK_LINES {
            self.lines.remove(0);
        }
        self.cursor_x = 0;
        // Follow the bottom of the output.
        self.view_offset = 0;
    }

    /// Writes a whole string, handling control characters.
    fn put_str(&mut self, s: &str) {
        for ch in s.chars() {
            match ch {
                '\n' => self.newline(),
                '\r' => self.cursor_x = 0,
                '\t' => {
                    let n = 8 - (self.cursor_x % 8);
                    for _ in 0..n {
                        self.put_char(' ');
                    }
                }
                c => self.put_char(c),
            }
        }
    }

    /// Renders the visible window to the active display backend.
    fn render(&mut self) {
        if !self.initialized {
            return;
        }
        let n = self.lines.len();
        let max_offset = n.saturating_sub(self.rows);
        if self.view_offset > max_offset {
            self.view_offset = max_offset;
        }
        let bottom = n.saturating_sub(self.view_offset);
        let start = bottom.saturating_sub(self.rows);

        let mut row = 0;
        for line in self.lines.iter().skip(start).take(bottom - start) {
            for col in 0..self.cols {
                self.blit(row, col, line[col]);
            }
            row += 1;
        }
        // Pad the rest of the screen with blank lines.
        while row < self.rows {
            for col in 0..self.cols {
                self.blit(row, col, Cell::blank());
            }
            row += 1;
        }
        self.render_cursor_cell();
    }

    /// Writes one cell to the display backend.
    fn blit(&self, row: usize, col: usize, cell: Cell) {
        if crate::framebuffer::is_present() {
            let fg = PALETTE[(cell.fg as usize) & 0x0F];
            let bg = PALETTE[(cell.bg as usize) & 0x0F];
            crate::framebuffer::draw_char(col, row, cell.ch, fg, bg);
        } else {
            crate::vga::write_char_at(row, col, cell.ch, cell.fg, cell.bg);
        }
    }

    /// Draws (or hides) the blinking cursor cell.
    fn render_cursor_cell(&mut self) {
        if !self.initialized || !self.cursor_visible || !self.cursor_on {
            return;
        }
        // The cursor is always on the last line, which is only visible when we
        // are not scrolled back.
        if self.view_offset != 0 {
            return;
        }
        if let Some(line) = self.lines.last() {
            let col = self.cursor_x.min(self.cols - 1);
            let cell = line[col];
            let inverted = Cell {
                ch: cell.ch,
                fg: cell.bg,
                bg: cell.fg,
            };
            self.blit(self.rows - 1, col, inverted);
        }
    }

    /// Clears the whole screen (keeps the scrollback history).
    fn clear_screen(&mut self) {
        self.lines.clear();
        for _ in 0..self.rows {
            self.lines.push(vec![Cell::blank(); self.cols]);
        }
        self.cursor_x = 0;
        self.view_offset = 0;
    }

    /// Redraws the current input line after an edit.
    fn redraw_input(&mut self, prompt: &str, buf: &[char], cursor: usize) {
        self.view_offset = 0;
        if self.lines.is_empty() {
            self.lines.push(vec![Cell::blank(); self.cols]);
        }
        let line = self.lines.last_mut().unwrap();
        for cell in line.iter_mut() {
            *cell = Cell::blank();
        }
        let prompt_chars: Vec<char> = prompt.chars().collect();
        let mut pos = 0;
        for &ch in prompt_chars.iter().take(self.cols) {
            line[pos] = Cell {
                ch,
                fg: 10,
                bg: self.bg,
            };
            pos += 1;
        }
        for &ch in buf.iter() {
            if pos < self.cols {
                line[pos] = Cell {
                    ch,
                    fg: self.fg,
                    bg: self.bg,
                };
                pos += 1;
            }
        }
        self.cursor_x = (prompt_chars.len() + cursor).min(self.cols.saturating_sub(1));
        self.render();
    }

    /// Stores a command in the history.
    fn add_history(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if self.history.last().map(|x| x.as_str()) == Some(s) {
            return;
        }
        self.history.push(s.to_string());
        while self.history.len() > HISTORY_MAX {
            self.history.remove(0);
        }
        self.hist_index = -1;
    }

    /// Recalls a history entry: `delta` is -1 for older, +1 for newer.
    fn recall_history(&mut self, delta: isize) -> Option<alloc::string::String> {
        if self.history.is_empty() {
            return None;
        }
        self.hist_index += delta;
        if self.hist_index < 0 {
            self.hist_index = 0;
        }
        if self.hist_index >= self.history.len() as isize {
            self.hist_index = self.history.len() as isize - 1;
        }
        Some(self.history[self.hist_index as usize].clone())
    }

    /// Handles tab completion for the current input.
    fn do_completion(&mut self, prompt: &str, buf: &mut Vec<char>, cursor: &mut usize) {
        let Some(hook) = self.completion else {
            return;
        };
        let text: alloc::string::String = buf.iter().collect();
        let word_start = text
            .rfind(|c: char| c.is_whitespace())
            .map(|i| i + 1)
            .unwrap_or(0);
        let word = &text[word_start..];
        let matches = hook(word);
        if matches.is_empty() {
            return;
        }
        if matches.len() == 1 {
            // Replace the word with the unique completion.
            buf.truncate(word_start);
            for ch in matches[0].chars() {
                buf.push(ch);
            }
            *cursor = buf.len();
            self.redraw_input(prompt, buf, *cursor);
        } else {
            // List the possibilities below the input line.
            self.put_str("\n");
            for m in matches {
                self.put_str(&m);
                self.put_str("  ");
            }
            self.put_str("\n");
            self.render();
            self.redraw_input(prompt, buf, *cursor);
        }
    }
}

/// The global terminal.
static TERMINAL: Mutex<Terminal> = Mutex::new(Terminal::new());

/// While `Some`, all `kprint!` / `kprintln!` output is accumulated into this
/// buffer instead of being rendered. The GUI terminal uses this to capture a
/// command's output.
static CAPTURE: Mutex<Option<alloc::string::String>> = Mutex::new(None);

/// Starts capturing terminal output. Any previous capture is discarded.
pub fn capture_begin() {
    *CAPTURE.lock() = Some(alloc::string::String::new());
}

/// Whether output is being captured, which means that the user cannot see it
/// until the command ends.
pub fn is_capturing() -> bool {
    CAPTURE.lock().is_some()
}

/// Asks for a secret: shows a `*` for each character and keeps the answer out
/// of the command history. `None` if the user pressed Ctrl+C or Escape.
pub fn read_secret(prompt: &str) -> Option<alloc::string::String> {
    let mut secret = alloc::string::String::new();
    print(prompt);
    loop {
        match crate::keyboard::read_key() {
            KeyEvent::Char(c) => {
                secret.push(c);
                print("*");
            }
            KeyEvent::Key(KeyKind::Backspace) => {
                if secret.pop().is_some() {
                    // Draw the line again with the last star blanked out.
                    let line = alloc::format!("\r{prompt}{}", "*".repeat(secret.chars().count()));
                    print(&alloc::format!("{line} {line}"));
                }
            }
            KeyEvent::Key(KeyKind::Enter) => {
                println("");
                return Some(secret);
            }
            KeyEvent::Key(KeyKind::CtrlC | KeyKind::Escape) => {
                println("");
                return None;
            }
            _ => {}
        }
    }
}

/// Stops capturing and returns the captured output split into lines (trailing
/// empty lines removed).
pub fn capture_end() -> alloc::vec::Vec<alloc::string::String> {
    let mut cap = CAPTURE.lock();
    let s = cap.take().unwrap_or_default();
    let mut lines: alloc::vec::Vec<alloc::string::String> =
        s.split('\n').map(alloc::string::ToString::to_string).collect();
    while lines.last().map(|l| l.is_empty()) == Some(true) {
        lines.pop();
    }
    lines
}

/// Appends `s` to the capture buffer, if capturing. Returns `true` if the
/// output was captured (and should not be rendered).
fn capture_write(s: &str, newline: bool) -> bool {
    let mut cap = CAPTURE.lock();
    if let Some(buf) = cap.as_mut() {
        buf.push_str(s);
        if newline {
            buf.push('\n');
        }
        true
    } else {
        false
    }
}

/// Initializes the terminal. Must be called exactly once with the `BootInfo`.
///
/// Returns `true` if a graphical framebuffer is in use, `false` if the kernel
/// falls back to VGA text mode.
pub fn init(boot_info: &'static mut bootloader_api::BootInfo) -> bool {
    let has_fb = crate::framebuffer::init(boot_info);
    let (cols, rows) = if has_fb {
        (crate::framebuffer::char_cols(), crate::framebuffer::char_rows())
    } else {
        (crate::vga::WIDTH, crate::vga::HEIGHT)
    };

    let mut t = TERMINAL.lock();
    t.cols = cols.max(1);
    t.rows = rows.max(1);
    t.clear_screen();
    t.initialized = true;
    t.render();
    has_fb
}

/// Registers the tab-completion hook used by `read_line`.
pub fn set_completion(hook: CompletionHook) {
    TERMINAL.lock().completion = Some(hook);
}

/// Prints a string to the terminal.
pub fn print(s: &str) {
    if capture_write(s, false) {
        return;
    }
    let mut t = TERMINAL.lock();
    t.put_str(s);
    t.render();
}

/// Prints a formatted string to the terminal.
pub fn print_fmt(args: fmt::Arguments) {
    let s = alloc::format!("{}", args);
    print(&s);
}

/// Prints a string followed by a newline to the terminal.
pub fn println(s: &str) {
    if capture_write(s, true) {
        return;
    }
    let mut t = TERMINAL.lock();
    t.put_str(s);
    t.newline();
    t.render();
}

/// Clears the terminal screen.
pub fn clear() {
    if CAPTURE.lock().is_some() {
        // While capturing, "clear" empties the captured output instead.
        *CAPTURE.lock() = Some(alloc::string::String::new());
        return;
    }
    let mut t = TERMINAL.lock();
    t.clear_screen();
    t.render();
}

/// Redraws the whole terminal, discarding any scroll-back position. The GUI
/// calls this when it hands the screen back to the shell.
pub fn refresh() {
    let mut t = TERMINAL.lock();
    if t.initialized {
        t.view_offset = 0;
        t.render();
    }
}

/// Sets the terminal foreground color (0-15).
pub fn set_fg(color: u8) {
    let mut t = TERMINAL.lock();
    t.fg = color;
}

/// Sets the terminal background color (0-15).
pub fn set_bg(color: u8) {
    let mut t = TERMINAL.lock();
    t.bg = color;
}

/// Resets the colors to light gray on black.
pub fn reset_colors() {
    let mut t = TERMINAL.lock();
    t.fg = 7;
    t.bg = 0;
}

/// Sets both foreground and background colors at once.
pub fn set_color(fg: u8, bg: u8) {
    let mut t = TERMINAL.lock();
    t.fg = fg;
    t.bg = bg;
}

/// Shows or hides the cursor.
pub fn set_cursor_visible(visible: bool) {
    let mut t = TERMINAL.lock();
    t.cursor_visible = visible;
}

/// Toggles the cursor blink phase. Called periodically from the timer path.
pub fn tick_cursor() {
    if let Some(mut t) = TERMINAL.try_lock() {
        t.cursor_on = !t.cursor_on;
        if t.initialized {
            t.render_cursor_cell();
        }
    }
}

/// Returns the number of visible character rows.
pub fn rows() -> usize {
    TERMINAL.lock().rows
}

/// Returns the number of visible character columns.
pub fn cols() -> usize {
    TERMINAL.lock().cols
}

/// Reads one full line of input starting after `prompt`.
///
/// Returns `None` when the user presses Ctrl+C (abort). The typed line (with
/// the newline removed) is returned on Enter.
pub fn read_line(prompt: &str) -> Option<alloc::string::String> {
    {
        let mut t = TERMINAL.lock();
        t.put_str(prompt);
        t.render();
    }

    let mut buf: Vec<char> = Vec::new();
    let mut cursor: usize = 0;

    loop {
        let event = crate::keyboard::read_key();
        let mut t = TERMINAL.lock();
        match event {
            KeyEvent::Char(c) => {
                if cursor <= buf.len() {
                    buf.insert(cursor, c);
                    cursor += 1;
                }
                t.redraw_input(prompt, &buf, cursor);
            }
            KeyEvent::Key(KeyKind::Enter) => {
                let line: alloc::string::String = buf.iter().collect();
                t.add_history(&line);
                t.newline();
                t.render();
                return Some(line);
            }
            KeyEvent::Key(KeyKind::Backspace) => {
                if cursor > 0 {
                    buf.remove(cursor - 1);
                    cursor -= 1;
                    t.redraw_input(prompt, &buf, cursor);
                }
            }
            KeyEvent::Key(KeyKind::Delete) => {
                if cursor < buf.len() {
                    buf.remove(cursor);
                    t.redraw_input(prompt, &buf, cursor);
                }
            }
            KeyEvent::Key(KeyKind::ArrowLeft) => {
                if cursor > 0 {
                    cursor -= 1;
                    t.redraw_input(prompt, &buf, cursor);
                }
            }
            KeyEvent::Key(KeyKind::ArrowRight) => {
                if cursor < buf.len() {
                    cursor += 1;
                    t.redraw_input(prompt, &buf, cursor);
                }
            }
            KeyEvent::Key(KeyKind::Home) => {
                cursor = 0;
                t.redraw_input(prompt, &buf, cursor);
            }
            KeyEvent::Key(KeyKind::End) => {
                cursor = buf.len();
                t.redraw_input(prompt, &buf, cursor);
            }
            KeyEvent::Key(KeyKind::ArrowUp) => {
                if let Some(recalled) = t.recall_history(-1) {
                    buf = recalled.chars().collect();
                    cursor = buf.len();
                    t.redraw_input(prompt, &buf, cursor);
                }
            }
            KeyEvent::Key(KeyKind::ArrowDown) => {
                if let Some(recalled) = t.recall_history(1) {
                    buf = recalled.chars().collect();
                    cursor = buf.len();
                    t.redraw_input(prompt, &buf, cursor);
                }
            }
            KeyEvent::Key(KeyKind::Tab) => {
                t.do_completion(prompt, &mut buf, &mut cursor);
            }
            KeyEvent::Key(KeyKind::CtrlL) => {
                t.clear_screen();
                t.put_str(prompt);
                t.render();
                t.redraw_input(prompt, &buf, cursor);
            }
            KeyEvent::Key(KeyKind::CtrlC) => {
                t.newline();
                t.render();
                return None;
            }
            KeyEvent::Key(KeyKind::PageUp) => {
                t.view_offset = t
                    .view_offset
                    .saturating_add(t.rows.saturating_sub(1));
                t.render();
            }
            KeyEvent::Key(KeyKind::PageDown) => {
                t.view_offset = t.view_offset.saturating_sub(t.rows.saturating_sub(1));
                t.render();
            }
            _ => {}
        }
    }
}

/// Returns a copy of the command history.
pub fn history() -> alloc::vec::Vec<alloc::string::String> {
    TERMINAL.lock().history.clone()
}

/// Prints the panic message to the terminal (in red).
pub fn panic_print(info: &core::panic::PanicInfo) {
    if let Some(mut t) = TERMINAL.try_lock() {
        if t.initialized {
            t.fg = 12;
            t.bg = 0;
            let msg = alloc::format!("{}", info);
            t.put_str("KERNEL PANIC: ");
            t.put_str(&msg);
            t.newline();
            t.render();
        }
    }
}

// ---------------------------------------------------------------------------
// Macros
// ---------------------------------------------------------------------------

/// Prints a formatted string to the terminal.
#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => {
        $crate::terminal::print_fmt(format_args!($($arg)*))
    };
}

/// Prints a formatted string followed by a newline to the terminal.
#[macro_export]
macro_rules! kprintln {
    () => {
        $crate::terminal::println("")
    };
    ($($arg:tt)*) => {
        $crate::terminal::println(&alloc::format!($($arg)*))
    };
}
