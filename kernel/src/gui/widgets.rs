//! # gui/widgets.rs
//!
//! The basic interactive widgets: buttons, labels, text boxes and checkboxes.
//!
//! Widgets live inside a [`Window`](crate::gui::Window); their rectangles are
//! expressed relative to the window's *client area*. Drawing and hit-testing
//! take an `(ox, oy)` origin so the widget can be rendered at the right place
//! on screen.
//!
//! Mouse interaction is intentionally simple: [`Widget::press`] is called on
//! the button-down and [`Widget::release`] on the button-up. A click is
//! latched as a flag (e.g. `Button::clicked`) that the window manager polls
//! once per frame, which avoids any callback plumbing.

use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;

use crate::gui::theme as t;
use crate::gui::theme::Color;

/// A rectangle, in window-client coordinates.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub const fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Rect { x, y, w, h }
    }

    /// Returns `true` if the point (relative to the same origin) is inside.
    pub fn contains(&self, px: usize, py: usize) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

/// A push button.
pub struct Button {
    pub id: u32,
    pub label: String,
    pub rect: Rect,
    /// Set while the mouse button is held down over the button.
    pub pressed: bool,
    /// Latched when a full click (press + release inside) completes.
    pub clicked: bool,
}

impl Button {
    pub fn new(id: u32, label: &str, x: usize, y: usize, w: usize, h: usize) -> Self {
        Button {
            id,
            label: label.into(),
            rect: Rect::new(x, y, w, h),
            pressed: false,
            clicked: false,
        }
    }

    /// Renders the button. The bevel is inverted while pressed and the label
    /// nudges down one pixel, exactly like the classic look.
    pub fn render(&self, ox: usize, oy: usize) {
        let bx = ox + self.rect.x;
        let by = oy + self.rect.y;
        let (w, h) = (self.rect.w, self.rect.h);
        t::fill(bx, by, w, h, t::FACE);
        t::draw_bevel(bx, by, w, h, !self.pressed);
        if self.pressed {
            t::fill(bx + 2, by + 2, w - 4, h - 4, Color(0xA8, 0xA8, 0xA8));
        }
        let tw = t::text_width(&self.label);
        let tx = bx + w / 2 - tw / 2;
        let ty = by + h / 2 - t::FONT_H / 2;
        let (tx, ty) = if self.pressed { (tx + 1, ty + 1) } else { (tx, ty) };
        t::draw_text(tx, ty, &self.label, t::BLACK);
    }
}

/// A static text label.
pub struct Label {
    pub id: u32,
    pub text: String,
    pub rect: Rect,
    pub color: Color,
    /// When set, the window manager mirrors text-box input into this label
    /// (used by the demo's "echo" box).
    pub echo: bool,
}

impl Label {
    pub fn new(id: u32, text: &str, x: usize, y: usize) -> Self {
        Label {
            id,
            text: text.into(),
            rect: Rect::new(x, y, t::text_width(text), t::FONT_H),
            color: t::BLACK,
            echo: false,
        }
    }

    pub fn render(&self, ox: usize, oy: usize) {
        t::draw_text(ox + self.rect.x, oy + self.rect.y, &self.text, self.color);
    }
}

/// A single-line text entry field.
pub struct TextBox {
    pub rect: Rect,
    pub text: String,
    /// Whether this box currently receives keyboard input.
    pub active: bool,
    /// Character index where the cursor sits.
    pub cursor: usize,
    /// Latched when the text changed, for the window manager to react.
    pub changed: bool,
}

impl TextBox {
    pub fn new(x: usize, y: usize, w: usize) -> Self {
        TextBox {
            rect: Rect::new(x, y, w, t::FONT_H + 10),
            text: String::new(),
            active: false,
            cursor: 0,
            changed: false,
        }
    }

    pub fn render(&self, ox: usize, oy: usize) {
        let bx = ox + self.rect.x;
        let by = oy + self.rect.y;
        let (w, h) = (self.rect.w, self.rect.h);
        t::draw_bevel(bx, by, w, h, false);
        t::fill(bx + 2, by + 2, w - 4, h - 4, t::WHITE);
        // The text is clipped to the field.
        let text = &self.text;
        t::draw_text(bx + 4, by + h / 2 - t::FONT_H / 2, text, t::BLACK);
        if self.active {
            let cx = bx + 4 + self.cursor * t::FONT_W;
            t::fill(cx, by + 3, 1, h - 6, t::BLACK);
        }
    }

    pub fn insert_char(&mut self, c: char) {
        self.text.insert(self.cursor.min(self.text.len()), c);
        self.cursor += 1;
        self.changed = true;
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.text.remove(self.cursor - 1);
            self.cursor -= 1;
            self.changed = true;
        }
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.text.len() {
            self.cursor += 1;
        }
    }
}

/// A checkbox with a label.
pub struct CheckBox {
    pub label: String,
    pub rect: Rect,
    pub checked: bool,
    /// Latched when the user clicks the box.
    pub clicked: bool,
}

impl CheckBox {
    pub fn new(label: &str, x: usize, y: usize) -> Self {
        CheckBox {
            label: label.into(),
            rect: Rect::new(x, y, 16 + t::text_width(label), 16),
            checked: false,
            clicked: false,
        }
    }

    pub fn render(&self, ox: usize, oy: usize) {
        let bx = ox + self.rect.x;
        let by = oy + self.rect.y;
        t::draw_bevel(bx, by, 13, 13, false);
        t::fill(bx + 1, by + 1, 11, 11, t::WHITE);
        if self.checked {
            // A small check mark.
            t::draw_line(bx as isize + 3, by as isize + 6, bx as isize + 6, by as isize + 9, t::BLACK);
            t::draw_line(bx as isize + 6, by as isize + 9, bx as isize + 10, by as isize + 3, t::BLACK);
        }
        t::draw_text(bx + 16, by + 4, &self.label, t::BLACK);
    }
}

/// Maximum number of scrollback lines kept in a [`GuiTerminal`].
const TERM_MAX_LINES: usize = 2000;

/// An interactive terminal window: shows command output in a scrollback and
/// runs commands against the shell (`crate::commands`). Output is captured via
/// [`crate::terminal::capture_begin`] / [`crate::terminal::capture_end`].
pub struct GuiTerminal {
    pub rect: Rect,
    /// Whether this terminal currently receives keyboard input.
    pub active: bool,
    /// Scrollback text lines (bottom line is the input line).
    lines: Vec<String>,
    /// The current input buffer.
    input: Vec<char>,
    cursor: usize,
    history: Vec<String>,
    hist_index: isize,
    /// Number of character columns / rows the widget fits.
    cols: usize,
    rows: usize,
}

impl GuiTerminal {
    pub fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        let cols = (w.saturating_sub(10) / t::FONT_W).max(1);
        let rows = (h.saturating_sub(10) / t::FONT_H).max(1);
        let mut lines = Vec::new();
        lines.push(String::from("VIBECODED GUI TERMINAL"));
        lines.push(String::from("Type 'help' for commands."));
        lines.push(String::new());
        GuiTerminal {
            rect: Rect::new(x, y, w, h),
            active: false,
            lines,
            input: Vec::new(),
            cursor: 0,
            history: Vec::new(),
            hist_index: -1,
            cols,
            rows,
        }
    }

    /// The shell-style prompt, e.g. `user@vibecoded:/# `.
    fn prompt(&self) -> String {
        alloc::format!("user@vibecoded:{}# ", crate::shell::cwd())
    }

    fn push_line(&mut self, line: String) {
        self.lines.push(line);
        while self.lines.len() > TERM_MAX_LINES {
            self.lines.remove(0);
        }
    }

    fn recall(&mut self, delta: isize) -> bool {
        if self.history.is_empty() {
            return false;
        }
        self.hist_index += delta;
        self.hist_index = self.hist_index.clamp(0, self.history.len() as isize - 1);
        let line = self.history[self.hist_index as usize].clone();
        self.input = line.chars().collect();
        self.cursor = self.input.len();
        true
    }

    pub fn insert_char(&mut self, c: char) {
        if self.cursor > self.input.len() {
            self.cursor = self.input.len();
        }
        self.input.insert(self.cursor, c);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.input.remove(self.cursor - 1);
            self.cursor -= 1;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.input.len() {
            self.input.remove(self.cursor);
        }
    }

    pub fn cursor_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn cursor_right(&mut self) {
        if self.cursor < self.input.len() {
            self.cursor += 1;
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.input.len();
    }

    pub fn history_prev(&mut self) {
        self.recall(-1);
    }

    pub fn history_next(&mut self) {
        self.recall(1);
    }

    pub fn tab(&mut self) {
        for _ in 0..4 {
            self.insert_char(' ');
        }
    }

    /// Called on Enter. Echoes the command line and, if a command was typed,
    /// returns it for the window manager to execute (`None` otherwise). `clear`
    /// is handled here directly.
    pub fn enter(&mut self) -> Option<String> {
        let cmd: String = self.input.iter().collect();
        self.input.clear();
        self.cursor = 0;
        if !cmd.trim().is_empty() && self.history.last().map(|h| h.as_str()) != Some(cmd.as_str()) {
            self.history.push(cmd.clone());
            if self.history.len() > 100 {
                self.history.remove(0);
            }
        }
        self.hist_index = -1;
        self.push_line(alloc::format!("{}{}", self.prompt(), cmd));
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed == "clear" {
            self.lines.clear();
            return None;
        }
        Some(cmd)
    }

    /// Appends command output lines to the scrollback.
    pub fn append_lines(&mut self, lines: &[String]) {
        for line in lines {
            self.push_line(line.clone());
        }
    }

    pub fn render(&self, ox: usize, oy: usize) {
        let bx = ox + self.rect.x;
        let by = oy + self.rect.y;
        let (w, h) = (self.rect.w, self.rect.h);
        t::fill(bx, by, w, h, t::BLACK);
        t::draw_bevel(bx, by, w, h, false);
        let pad_x = 5usize;
        let pad_y = 5usize;
        let vis = self.rows.saturating_sub(1);
        let input_y = by + pad_y + vis * t::FONT_H;
        // Scrollback: the last `vis` lines above the input line.
        let start = self.lines.len().saturating_sub(vis);
        for i in start..self.lines.len() {
            let y = by + pad_y + (i - start) * t::FONT_H;
            if y >= input_y {
                break;
            }
            t::draw_text(bx + pad_x, y, &self.lines[i], t::WHITE);
        }
        // Input line.
        let prompt = self.prompt();
        let prompt_len = prompt.chars().count();
        let mut buf = prompt.clone();
        for ch in &self.input {
            buf.push(*ch);
        }
        t::draw_text(bx + pad_x, input_y, &buf, t::Color(0x55, 0xFF, 0x55));
        if self.active {
            let cx = bx + pad_x + (prompt_len + self.cursor) * t::FONT_W;
            t::fill(cx, input_y, t::FONT_W, t::FONT_H, t::WHITE);
            let ch = self.input.get(self.cursor).copied().unwrap_or(' ');
            let glyph = crate::framebuffer::glyph(ch);
            crate::framebuffer::draw_glyph(cx, input_y, glyph, (0, 0, 0), (255, 255, 255));
        }
    }
}

/// A "web browser" that is 100% vibes: the home page is a Google lookalike and
/// searches usually return a realistic-looking (but entirely fake) results
/// page. Every now and then a search goes wrong and the troll face shows up
/// while the kernel plays `faaah.mp3` through the AC'97 card — but it is
/// never announced, you just have to notice it. The odds are rare and no
/// query can force them, so a troll can hit a search or even the home page
/// at any time.
pub struct Browser {
    pub rect: Rect,
    /// Whether this browser currently receives keyboard input.
    pub active: bool,
    /// `false` shows the home page; `true` shows the search results page.
    pub searching: bool,
    /// When set, the results page is a troll face instead of fake results.
    pub trolled: bool,
    /// The current search query (shown in the address bar).
    pub query: Vec<char>,
    cursor: usize,
    /// Tiny LCG state used to roll whether a search trolls.
    rng: u32,
}

impl Browser {
    pub fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Browser {
            rect: Rect::new(x, y, w, h),
            active: false,
            searching: false,
            trolled: false,
            query: Vec::new(),
            cursor: 0,
            rng: (crate::timer::ticks() as u32)
                .wrapping_mul(2654435761)
                .wrapping_add(0x9E37_79B9),
        }
    }

    /// Mixes the current kernel uptime into the LCG state, so every roll is
    /// effectively fresh noise rather than a replayable sequence: no query,
    /// timing trick or reboot pattern can predict the outcome.
    fn jitter(&mut self) {
        let now = (crate::timer::ticks() as u32).wrapping_mul(2654435761);
        self.rng = self.rng.wrapping_add(now).wrapping_mul(1664525).wrapping_add(1013904223);
    }

    /// Runs a search: flips to the results page and decides whether the user
    /// gets (unexpectedly) trolled. Returns `true` when trolled so the window
    /// manager knows to play the sound.
    ///
    /// The roll is deliberately rare and keyword-independent: no query can
    /// force or avoid it, so there is no way to see it coming.
    pub fn do_search(&mut self) -> bool {
        self.searching = true;
        self.trolled = false;
        self.jitter();
        self.trolled = self.rng % 10 == 0; // ~1 in 10 searches
        self.trolled
    }

    /// Goes back to the home page. Very occasionally the home page itself is
    /// the victim of a troll (the safest place, after all). Returns `true`
    /// when trolled so the window manager plays the sound.
    pub fn do_home(&mut self) -> bool {
        self.searching = false;
        self.trolled = false;
        self.jitter();
        self.trolled = self.rng % 13 == 0; // ~1 in 13 home clicks
        self.trolled
    }

    /// The query as a string.
    pub fn query_string(&self) -> String {
        self.query.iter().collect()
    }

    pub fn insert_char(&mut self, c: char) {
        self.query.insert(self.cursor.min(self.query.len()), c);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.query.remove(self.cursor - 1);
            self.cursor -= 1;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.query.len() {
            self.query.remove(self.cursor);
        }
    }

    pub fn cursor_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn cursor_right(&mut self) {
        if self.cursor < self.query.len() {
            self.cursor += 1;
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.query.len();
    }

    /// Draws the logo `vibegle` with each letter in a Google-ish color, scaled
    /// 2x, centered horizontally at `(_, y)` within a `width`-wide area.
    fn draw_logo(&self, cx: usize, y: usize, width: usize) {
        let letters = ['v', 'i', 'b', 'e', 'g', 'l', 'e'];
        let colors = [
            t::Color(0x34, 0x5C, 0xE0),
            t::Color(0xE0, 0x2E, 0x1B),
            t::Color(0xF2, 0xB3, 0x00),
            t::Color(0x34, 0x5C, 0xE0),
            t::Color(0x1E, 0x96, 0x37),
            t::Color(0xE0, 0x2E, 0x1B),
            t::Color(0x34, 0x5C, 0xE0),
        ];
        let scale = 3;
        let total = letters.len() * t::FONT_W * scale;
        let x0 = cx + width / 2 - total / 2;
        for (i, ch) in letters.iter().enumerate() {
            t::draw_char_scaled(*ch, x0 + i * t::FONT_W * scale, y, colors[i], scale);
        }
    }

    pub fn render(&self, ox: usize, oy: usize) {
        let bx = ox + self.rect.x;
        let by = oy + self.rect.y;
        let (w, h) = (self.rect.w, self.rect.h);
        t::fill(bx, by, w, h, t::WHITE);

        // Toolbar row: address bar.
        t::draw_bevel(bx + 4, by + 4, w - 8, 22, false);
        t::fill(bx + 5, by + 5, w - 10, 20, t::WHITE);
        let q = self.query_string();
        t::draw_text(bx + 8, by + 11, &q, t::BLACK);
        if self.active {
            let cx = bx + 8 + self.cursor * t::FONT_W;
            t::fill(cx, by + 10, 1, 11, t::BLACK);
        }

        let cy = by + 34;
        if self.trolled {
            // ---- "No results": the troll strikes ----
            let qq = if q.is_empty() { "(nothing)" } else { &q };
            let line = if self.searching {
                alloc::format!("Your search - \"{qq}\" - did not match any documents.")
            } else {
                alloc::format!("The home page could not be displayed. So sorry.")
            };
            t::draw_text(bx + 12, cy + 6, &line, t::BLACK);
            t::draw_text(bx + 12, cy + 20, "Suggestions:", t::BLACK);
            t::draw_text(bx + 20, cy + 34, "  make sure all words are spelled correctly", t::BLACK);
            t::draw_text(bx + 20, cy + 48, "  try different keywords", t::BLACK);
            // The troll face, scaled to fit the remaining space.
            let avail_w = w.saturating_sub(24);
            let avail_h = h.saturating_sub(cy - by + 72);
            let (tw, th) = (crate::gui::troll_meta::TROLL_W, crate::gui::troll_meta::TROLL_H);
            if avail_w > 0 && avail_h > 0 && tw > 0 && th > 0 {
                let dw = if avail_h * tw / th <= avail_w { avail_h * tw / th } else { avail_w };
                let dh = dw * th / tw;
                let dx = bx + w / 2 - dw / 2;
                let dy = cy + 62;
                crate::gui::draw_image_scaled(dx, dy, dw, dh, tw, th, crate::gui::troll_meta::TROLL_RGB);
            }
        } else if !self.searching {
            // ---- Home page: a Google lookalike ----
            self.draw_logo(bx, cy + 36, w);
            let hint = if q.is_empty() { "search the web..." } else { &q };
            t::draw_text(
                bx + w / 2 - t::text_width(hint) / 2,
                cy + 100,
                hint,
                t::Color(0x60, 0x60, 0x60),
            );
            t::draw_text(
                bx + w / 2 - t::text_width("press Enter to search, or click the Search button") / 2,
                cy + 140,
                "press Enter to search, or click the Search button",
                t::Color(0x90, 0x90, 0x90),
            );
        } else {
            // ---- Results page: realistic-looking (but fake) results ----
            let qq = if q.is_empty() { "nothing".to_string() } else { q.clone() };
            let count = 1_200_000 + (self.rng % 700_000);
            let frac = (self.rng >> 8) % 100;
            t::draw_text(
                bx + 12,
                cy + 6,
                &alloc::format!("About {count} results (0.{frac:02} seconds)"),
                t::Color(0x54, 0x54, 0x54),
            );
            let title_col = t::Color(0x1A, 0x0D, 0xAB);
            let url_col = t::Color(0x00, 0x60, 0x00);
            let snip_col = t::Color(0x40, 0x40, 0x40);
            let vid = (self.rng >> 4) % 999999;
            for i in 0..4usize {
                let (title, url, snip) = match i {
                    0 => (
                        alloc::format!("{qq} - vibepedia, the free encyclopedia"),
                        alloc::format!("vibepedia.cool/wiki/{qq}"),
                        alloc::format!("{qq} is the most searched term on vibegle this week. Read the full article and find out why everyone is talking about it."),
                    ),
                    1 => (
                        alloc::format!("What is {qq}? 10 things you need to know"),
                        alloc::format!("facts.vibegle.net/{qq}"),
                        alloc::format!("We asked 100 people what {qq} meant to them, and the answers will surprise you. Number 7 is unhinged."),
                    ),
                    2 => (
                        alloc::format!("{qq} - stream it now on vibetube"),
                        alloc::format!("vibetube.net/watch?v={vid}"),
                        alloc::format!("Watch {qq} right now. 12M views and climbing - the algorithm loves this one, and so will you."),
                    ),
                    _ => (
                        alloc::format!("Buy {qq} today | vibeMart"),
                        alloc::format!("shop.vibemart.io/{qq}"),
                        alloc::format!("Free shipping on {qq} over $25. 4.5 stars from 3,204 ratings. 30-day returns, no questions asked."),
                    ),
                };
                let ry = cy + 30 + i * 52;
                t::draw_text(bx + 16, ry, &title, title_col);
                t::draw_text(bx + 16, ry + 14, &url, url_col);
                t::draw_text(bx + 16, ry + 28, &snip, snip_col);
            }
        }
    }
}

/// A widget in a window.
pub enum Widget {
    Button(Button),
    Label(Label),
    TextBox(TextBox),
    CheckBox(CheckBox),
    Terminal(GuiTerminal),
    Browser(Browser),
    Explorer(Explorer),
    Notepad(Notepad),
}

impl Widget {
    /// The widget's rectangle (window-client relative).
    pub fn rect(&self) -> Rect {
        match self {
            Widget::Button(b) => b.rect,
            Widget::Label(l) => l.rect,
            Widget::TextBox(t) => t.rect,
            Widget::CheckBox(c) => c.rect,
            Widget::Terminal(t) => t.rect,
            Widget::Browser(b) => b.rect,
            Widget::Explorer(e) => e.rect,
            Widget::Notepad(n) => n.rect,
        }
    }

    /// Stretches the "content" widgets (terminal, browser, explorer, notepad)
    /// to fill a client area of `cw x ch` after a window resize. Fixed widgets
    /// (buttons, ...) keep their positions, matching classic win9x behavior.
    pub fn resize_content(&mut self, cw: usize, ch: usize) {
        match self {
            Widget::Terminal(t) => {
                let w = cw.saturating_sub(16);
                let h = ch.saturating_sub(16);
                t.rect = Rect::new(8, 8, w.max(1), h.max(1));
            }
            Widget::Browser(b) => {
                let w = cw.saturating_sub(16);
                let h = ch.saturating_sub(16);
                b.rect = Rect::new(8, 8, w.max(1), h.max(1));
            }
            Widget::Explorer(e) => {
                let w = cw.saturating_sub(16);
                let h = ch.saturating_sub(16);
                e.rect = Rect::new(8, 8, w.max(1), h.max(1));
            }
            Widget::Notepad(n) => {
                let w = cw.saturating_sub(16);
                let h = ch.saturating_sub(16);
                n.rect = Rect::new(8, 8, w.max(1), h.max(1));
            }
            _ => {}
        }
    }

    pub fn render(&self, ox: usize, oy: usize) {
        match self {
            Widget::Button(b) => b.render(ox, oy),
            Widget::Label(l) => l.render(ox, oy),
            Widget::TextBox(t) => t.render(ox, oy),
            Widget::CheckBox(c) => c.render(ox, oy),
            Widget::Terminal(t) => t.render(ox, oy),
            Widget::Browser(b) => b.render(ox, oy),
            Widget::Explorer(e) => e.render(ox, oy),
            Widget::Notepad(n) => n.render(ox, oy),
        }
    }

    /// Handles a press at `(px, py)` (window-client coordinates).
    pub fn press(&mut self, px: usize, py: usize) {
        let inside = self.rect().contains(px, py);
        match self {
            Widget::Button(b) => b.pressed = inside,
            Widget::TextBox(t) => t.active = inside,
            Widget::Terminal(t) => t.active = inside,
            Widget::Browser(b) => b.active = inside,
            Widget::Notepad(n) => n.active = inside,
            Widget::CheckBox(c) => {
                if inside {
                    c.clicked = true;
                }
            }
            Widget::Explorer(e) => e.press_at(px, py),
            Widget::Label(_) => {}
        }
    }

    /// Handles a release at `(px, py)` (window-client coordinates). Returns
    /// whether the release happened inside this widget.
    pub fn release(&mut self, px: usize, py: usize) -> bool {
        let inside = self.rect().contains(px, py);
        match self {
            Widget::Button(b) => {
                if b.pressed && inside {
                    b.clicked = true;
                }
                b.pressed = false;
                inside
            }
            Widget::TextBox(_) => false,
            Widget::CheckBox(c) => c.clicked,
            Widget::Label(_) => false,
            Widget::Terminal(_) => false,
            Widget::Browser(_) => false,
            Widget::Explorer(_) => false,
            Widget::Notepad(_) => false,
        }
    }
}

// --- File explorer ---------------------------------------------------------

/// Height of a row in the explorer list.
const EXPLORER_ROW_H: usize = 16;
/// Height of the path header above the list.
const EXPLORER_HEADER_H: usize = 22;

/// One entry shown in the explorer list.
pub struct ExplorerEntry {
    pub is_dir: bool,
    pub name: String,
    pub size: usize,
    /// Row 0 of the list (the `..` entry, only outside `/`).
    pub is_parent: bool,
}

/// A file explorer: navigates the kernel's ramfs with the mouse. Directories
/// open in place; files latch an [`Explorer::open_request`] that the window
/// manager turns into a Notepad window.
pub struct Explorer {
    pub rect: Rect,
    /// The directory currently shown.
    pub cwd: String,
    /// The entries of `cwd` (plus the `..` row).
    pub entries: Vec<ExplorerEntry>,
    /// The row under the cursor on the last press.
    pub selected: Option<usize>,
    /// Latched full path of a file the user clicked, for the WM to open.
    pub open_request: Option<String>,
}

impl Explorer {
    pub fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        let mut e = Explorer {
            rect: Rect::new(x, y, w, h),
            cwd: String::from("/"),
            entries: Vec::new(),
            selected: None,
            open_request: None,
        };
        e.reload();
        e
    }

    /// Re-reads the current directory from the filesystem.
    pub fn reload(&mut self) {
        self.entries.clear();
        if self.cwd != "/" {
            self.entries.push(ExplorerEntry {
                is_dir: true,
                name: String::from(".."),
                size: 0,
                is_parent: true,
            });
        }
        if let Ok(list) = crate::filesystem::list(&self.cwd) {
            for m in list {
                self.entries.push(ExplorerEntry {
                    is_dir: m.kind == crate::filesystem::EntryKind::Directory,
                    name: m.name,
                    size: m.size,
                    is_parent: false,
                });
            }
        }
    }

    /// The full path of entry index `i` (or its parent when it is `..`).
    fn path_of(&self, i: usize) -> String {
        let entry = &self.entries[i];
        if entry.is_parent {
            let comps: Vec<&str> = self.cwd.split('/').filter(|c| !c.is_empty()).collect();
            let parent = &comps[..comps.len().saturating_sub(1)];
            if parent.is_empty() {
                String::from("/")
            } else {
                alloc::format!("/{}", parent.join("/"))
            }
        } else if self.cwd == "/" {
            alloc::format!("/{}", entry.name)
        } else {
            alloc::format!("{}/{}", self.cwd, entry.name)
        }
    }

    /// Handles a press inside the widget: enters directories, latches file
    /// open requests.
    pub fn press_at(&mut self, px: usize, py: usize) {
        crate::klog!("explorer: press_at client ({px},{py}) cwd={}", self.cwd);
        if !self.rect.contains(px, py) || py < self.rect.y + EXPLORER_HEADER_H {
            return;
        }
        let row = (py.saturating_sub(self.rect.y + EXPLORER_HEADER_H)) / EXPLORER_ROW_H;
        if row >= self.entries.len() {
            self.selected = Some(row);
            return;
        }
        self.selected = Some(row);
        let entry_idx = row;
        crate::klog!("explorer: row {row} entry={}", self.entries[row].name);
        if self.entries[entry_idx].is_dir {
            let dest = self.path_of(entry_idx);
            crate::klog!("explorer: dir -> {dest}");
            if dest != self.cwd {
                self.cwd = dest;
                self.reload();
            }
        } else {
            let req = self.path_of(entry_idx);
            crate::klog!("explorer: file -> {req}");
            self.open_request = Some(req);
        }
    }

    /// Events the window manager polls each frame.
    pub fn take_open_request(&mut self) -> Option<String> {
        self.open_request.take()
    }

    pub fn render(&self, ox: usize, oy: usize) {
        let bx = ox + self.rect.x;
        let by = oy + self.rect.y;
        let (w, h) = (self.rect.w, self.rect.h);
        t::fill(bx, by, w, h, t::WHITE);
        t::draw_bevel(bx, by, w, h, false);
        // Path header.
        t::fill(bx, by, w, EXPLORER_HEADER_H, t::FACE);
        t::fill(bx, by + EXPLORER_HEADER_H - 1, w, 1, t::SHADOW);
        t::draw_text(bx + 5, by + EXPLORER_HEADER_H / 2 - t::FONT_H / 2, &self.cwd, t::TITLE_ACTIVE);
        // Entry list.
        for (i, entry) in self.entries.iter().enumerate() {
            let ry = by + EXPLORER_HEADER_H + i * EXPLORER_ROW_H;
            if ry + EXPLORER_ROW_H > by + h {
                break;
            }
            if self.selected == Some(i) {
                t::fill(bx + 2, ry, w - 4, EXPLORER_ROW_H - 2, t::Color(0x00, 0x00, 0x60));
            }
            let name = if entry.is_dir {
                alloc::format!("{}/", entry.name)
            } else {
                entry.name.clone()
            };
            let color = if entry.is_dir {
                t::Color(0x00, 0x00, 0x80)
            } else {
                t::BLACK
            };
            let (tx, tc) = if self.selected == Some(i) {
                (t::WHITE, t::WHITE)
            } else {
                (color, color)
            };
            t::draw_text(bx + 6, ry + 4, &name, tx);
            if !entry.is_dir {
                let size = alloc::format!("{} B", entry.size);
                let sx = bx + w - t::text_width(&size) - 8;
                t::draw_text(sx, ry + 4, &size, tc);
            }
        }
    }
}

// --- Notepad ---------------------------------------------------------------

/// A minimal multi-line text editor: opens one file, supports typing,
/// Enter/Backspace/Delete/arrow keys and saving back through the filesystem.
pub struct Notepad {
    pub rect: Rect,
    /// Path of the open file.
    pub path: String,
    /// Whether this editor receives keyboard input.
    pub active: bool,
    /// `true` once the user changed something since the last save.
    pub modified: bool,
    lines: Vec<String>,
    cursor_row: usize,
    cursor_col: usize,
    scroll: usize,
}

impl Notepad {
    pub fn new(path: &str, x: usize, y: usize, w: usize, h: usize) -> Self {
        let mut n = Notepad {
            rect: Rect::new(x, y, w, h),
            path: path.into(),
            active: false,
            modified: false,
            lines: Vec::new(),
            cursor_row: 0,
            cursor_col: 0,
            scroll: 0,
        };
        n.open();
        n
    }

    /// Loads `path` into the editor (startup or after a save elsewhere).
    pub fn open(&mut self) {
        let text = crate::filesystem::read_string(&self.path).unwrap_or_else(|_| {
            String::from("(cannot read the file — it may not exist yet)")
        });
        self.lines = text.split('\n').map(|l| l.to_string()).collect();
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.scroll = 0;
        self.modified = false;
    }

    /// Writes the buffer back to `self.path`.
    pub fn save(&mut self) {
        let data = self.lines.join("\n");
        let _ = crate::filesystem::write_file(&self.path, data.as_bytes());
        self.modified = false;
    }

    // --- Editing -----------------------------------------------------------

    pub fn insert_char(&mut self, c: char) {
        let row = self.cursor_row.min(self.lines.len().saturating_sub(1));
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        let col = self.cursor_col.min(self.lines[row].len());
        self.lines[row].insert(col, c);
        self.cursor_col = col + 1;
        self.modified = true;
        crate::klog!("notepad: insert '{c}' -> modified={} line0={}", self.modified, self.lines[0]);
        self.ensure_visible();
    }

    pub fn newline(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        let row = self.cursor_row.min(self.lines.len() - 1);
        let col = self.cursor_col.min(self.lines[row].len());
        let rest = self.lines[row].split_off(col);
        self.lines.insert(row + 1, rest);
        self.cursor_row = row + 1;
        self.cursor_col = 0;
        self.modified = true;
        self.ensure_visible();
    }

    pub fn backspace(&mut self) {
        if self.lines.is_empty() {
            return;
        }
        let row = self.cursor_row.min(self.lines.len() - 1);
        let col = self.cursor_col.min(self.lines[row].len());
        if col > 0 {
            self.lines[row].remove(col - 1);
            self.cursor_col = col - 1;
        } else if row > 0 {
            let prev_len = self.lines[row - 1].len();
            let tail = self.lines.remove(row);
            self.lines[row - 1].push_str(&tail);
            self.cursor_row = row - 1;
            self.cursor_col = prev_len;
        }
        self.modified = true;
        self.ensure_visible();
    }

    pub fn delete(&mut self) {
        if self.lines.is_empty() {
            return;
        }
        let row = self.cursor_row.min(self.lines.len() - 1);
        let col = self.cursor_col.min(self.lines[row].len());
        if col < self.lines[row].len() {
            self.lines[row].remove(col);
        } else if row + 1 < self.lines.len() {
            let tail = self.lines.remove(row + 1);
            self.lines[row].push_str(&tail);
        }
        self.modified = true;
        self.ensure_visible();
    }

    pub fn cursor_left(&mut self) {
        let row = self.cursor_row.min(self.lines.len().saturating_sub(1));
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if row > 0 {
            self.cursor_row = row - 1;
            self.cursor_col = self.lines[row - 1].len();
        }
        self.ensure_visible();
    }

    pub fn cursor_right(&mut self) {
        if self.lines.is_empty() {
            return;
        }
        let row = self.cursor_row.min(self.lines.len() - 1);
        if self.cursor_col < self.lines[row].len() {
            self.cursor_col += 1;
        } else if row + 1 < self.lines.len() {
            self.cursor_row = row + 1;
            self.cursor_col = 0;
        }
        self.ensure_visible();
    }

    pub fn cursor_up(&mut self) {
        if self.cursor_row > 0 {
            self.cursor_row -= 1;
        }
        let row = self.cursor_row.min(self.lines.len().saturating_sub(1));
        if !self.lines.is_empty() {
            self.cursor_col = self.cursor_col.min(self.lines[row].len());
        }
        self.ensure_visible();
    }

    pub fn cursor_down(&mut self) {
        if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
        }
        let row = self.cursor_row.min(self.lines.len().saturating_sub(1));
        if !self.lines.is_empty() {
            self.cursor_col = self.cursor_col.min(self.lines[row].len());
        }
        self.ensure_visible();
    }

    pub fn home(&mut self) {
        self.cursor_col = 0;
        self.ensure_visible();
    }

    pub fn end(&mut self) {
        let row = self.cursor_row.min(self.lines.len().saturating_sub(1));
        if !self.lines.is_empty() {
            self.cursor_col = self.lines[row].len();
        }
        self.ensure_visible();
    }

    /// Scrolls the view so the cursor stays inside the visible rows.
    fn ensure_visible(&mut self) {
        let vis = self.rect.h.saturating_sub(18) / t::FONT_H;
        if self.cursor_row < self.scroll {
            self.scroll = self.cursor_row;
        } else if self.cursor_row >= self.scroll + vis {
            self.scroll = self.cursor_row.saturating_sub(vis) + 1;
        }
    }

    pub fn render(&self, ox: usize, oy: usize) {
        let bx = ox + self.rect.x;
        let by = oy + self.rect.y;
        let (w, h) = (self.rect.w, self.rect.h);
        t::fill(bx, by, w, h, t::WHITE);
        t::draw_bevel(bx, by, w, h, false);
        let top = by + 4;
        let bottom = by + h - 14;
        for (i, line) in self.lines.iter().enumerate().skip(self.scroll) {
            let y = top + (i - self.scroll) * t::FONT_H;
            if y + t::FONT_H > bottom {
                break;
            }
            if self.active && i == self.cursor_row {
                // The line with the cursor is inverted so the caret is clear.
                let col = self.cursor_col.min(line.len());
                let text = line.clone();
                t::draw_text(bx + 6, y, &text, t::BLACK);
                let cx = bx + 6 + col * t::FONT_W;
                t::fill(cx, y, t::FONT_W, t::FONT_H, t::BLACK);
                let ch = line.chars().nth(col).unwrap_or(' ');
                let glyph = crate::framebuffer::glyph(ch);
                crate::framebuffer::draw_glyph(cx, y, glyph, (255, 255, 255), (0, 0, 0));
            } else {
                t::draw_text(bx + 6, y, line, t::BLACK);
            }
        }
        // Status bar: path + modified marker.
        t::fill(bx, by + h - 14, w, 14, t::FACE);
        t::fill(bx, by + h - 15, w, 1, t::SHADOW);
        let star = if self.modified { " *" } else { "" };
        let status = alloc::format!("{}{}", self.path, star);
        crate::klog!("notepad: status '{}' draws at ({bx},{}) text-y {}", status, by + h - 14, by + h - 12);
        t::draw_text(bx + 5, by + h - 12, &status, t::TITLE_ACTIVE);
    }
}
