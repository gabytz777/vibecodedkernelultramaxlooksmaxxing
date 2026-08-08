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
        }
    }

    /// Handles a press inside the widget.
    pub fn press(&mut self, inside: bool) {
        match self {
            Widget::Button(b) => b.pressed = inside,
            Widget::TextBox(t) => t.active = inside,
            Widget::Terminal(t) => t.active = inside,
            Widget::Browser(b) => b.active = inside,
            Widget::CheckBox(c) => {
                if inside {
                    c.clicked = true;
                }
            }
            Widget::Label(_) => {}
        }
    }

    /// Handles a release. Returns the latched click state.
    pub fn release(&mut self, inside: bool) -> bool {
        match self {
            Widget::Button(b) => {
                if b.pressed && inside {
                    b.clicked = true;
                    b.pressed = false;
                    true
                } else {
                    b.pressed = false;
                    false
                }
            }
            Widget::TextBox(_) => false,
            Widget::CheckBox(c) => c.clicked,
            Widget::Label(_) => false,
            Widget::Terminal(_) => false,
            Widget::Browser(_) => false,
        }
    }
}
