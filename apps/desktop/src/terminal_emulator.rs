//! A small VT/ANSI terminal emulator: byte stream in, screen model out. No network, no UI.
//!
//! Supported (MVP):
//! * Printable text with incremental UTF-8, so a character split across reads is kept whole.
//!   Wide characters (CJK, emoji) take one cell; combining marks are dropped. Known limitation.
//! * C0 controls: BS, HT, LF/VT/FF, CR. Other controls are ignored.
//! * CSI: cursor moves (CUU/CUD/CUF/CUB/CNL/CPL/CHA/VPA/CUP/HVP), ED, EL, ICH, DCH, ECH, IL, DL,
//!   SU, SD, SGR, DECSTBM (scroll region), ANSI and DEC private modes (DECCKM, DECAWM, DECTCEM,
//!   DECOM, alternate screen 47/1047/1049, bracketed paste 2004, focus 1004, mouse 1000/1002/
//!   1003/1006 recognised only, no mouse reports), SCP/RCP, DSR (5n, 6n), DA (c).
//! * SGR: 0, 1, 2, 3, 4, 7, 22-24, 27, 30-37, 38, 39, 40-47, 48, 49, 90-97, 100-107. Colons inside
//!   38/48 are read like semicolons. 256 colours and truecolor are supported.
//! * ESC: DECSC/DECRC (7/8), IND, NEL, RI, RIS (c). Charset designators are skipped.
//! * OSC 0/2 (title), OSC 7 (cwd from a file URL), OSC 9;9 (cwd). Text is sanitised and capped;
//!   nothing from the stream is executed.
//! * Replies (DSR, DA) go to a bounded queue only while replies are enabled. The controller turns
//!   them off during replay so a recorded query does not get answered twice.
//!
//! Not implemented: reflow on resize, mouse reports, sixel, ligatures, DCS payloads, selection
//! UI. Unknown sequences are consumed without panicking.
//!
//! Limits: scrollback is capped (default 2000 lines, primary screen only), CSI has at most 16
//! parameters, OSC payloads are capped at 4 KiB, the reply queue at 64 entries, and dimensions at
//! 1000.
#![allow(dead_code)] // Title, cwd, selection and scrollback are not shown in the view yet; tests cover them.

use std::collections::VecDeque;

pub const DEFAULT_SCROLLBACK: usize = 2000;
const MAX_CSI_PARAMS: usize = 16;
const MAX_OSC_BYTES: usize = 4096;
const MAX_REPLIES: usize = 64;
const MAX_TITLE_CHARS: usize = 256;
const MAX_CWD_BYTES: usize = 4096;
const MAX_DIMENSION: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Attr {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub attr: Attr,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            attr: Attr::default(),
        }
    }
}

pub type Row = Vec<Cell>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    pub cursor_visible: bool,
    pub application_cursor: bool,
    pub autowrap: bool,
    pub origin: bool,
    pub bracketed_paste: bool,
    pub focus_events: bool,
    /// Mouse tracking was requested (1000, 1002, 1003 or 1006). The terminal screen sends
    /// reports while this is on.
    pub mouse_requested: bool,
    /// Button-drag reports wanted (1002 or 1003).
    pub mouse_drag: bool,
    /// SGR encoding wanted (1006); otherwise the X10 byte encoding is used.
    pub mouse_sgr: bool,
    pub alt_screen: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Self {
            cursor_visible: true,
            application_cursor: false,
            autowrap: true,
            origin: false,
            bracketed_paste: false,
            focus_events: false,
            mouse_requested: false,
            mouse_drag: false,
            mouse_sgr: false,
            alt_screen: false,
        }
    }
}

#[derive(Clone, Debug)]
struct Screen {
    rows: Vec<Row>,
    scrollback: VecDeque<Row>,
    /// (column, row), zero-based.
    cursor: (usize, usize),
}

impl Screen {
    fn new(cols: usize, rows: usize) -> Self {
        Self {
            rows: vec![blank_row(cols, Attr::default()); rows],
            scrollback: VecDeque::new(),
            cursor: (0, 0),
        }
    }
}

fn blank_row(cols: usize, attr: Attr) -> Row {
    vec![Cell { ch: ' ', attr }; cols]
}

/// Erased cells keep only the background colour of the pen, as terminals do.
fn erase_attr(pen: Attr) -> Attr {
    Attr {
        bg: pen.bg,
        ..Attr::default()
    }
}

fn tab_stops(cols: usize) -> Vec<bool> {
    (0..cols).map(|x| x % 8 == 0 && x != 0).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    CsiParam,
    CsiIntermediate,
    CsiIgnore,
    OscString,
    OscEscape,
    /// DCS, SOS, PM and APC payloads are consumed until the string terminator.
    StringIgnore,
    StringEscape,
}

#[derive(Clone, Copy, Debug, Default)]
struct Utf8 {
    buf: [u8; 4],
    len: usize,
    need: usize,
}

impl Utf8 {
    fn pending(&self) -> bool {
        self.need > 0
    }

    fn start(&mut self, lead: u8) -> bool {
        let need = match lead {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return false,
        };
        self.buf = [0; 4];
        self.buf[0] = lead;
        self.len = 1;
        self.need = need;
        true
    }

    /// Adds a continuation byte. Returns the character once complete (U+FFFD when invalid).
    fn push(&mut self, byte: u8) -> Option<char> {
        self.buf[self.len] = byte;
        self.len += 1;
        if self.len < self.need {
            return None;
        }
        let ch = std::str::from_utf8(&self.buf[..self.need])
            .ok()
            .and_then(|text| text.chars().next())
            .unwrap_or('\u{FFFD}');
        self.need = 0;
        self.len = 0;
        Some(ch)
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The emulator state for one terminal.
#[derive(Debug)]
pub struct Emulator {
    cols: usize,
    rows: usize,
    primary: Screen,
    alt: Screen,
    alt_active: bool,
    pen: Attr,
    modes: Modes,
    top: usize,
    bottom: usize,
    tabs: Vec<bool>,
    wrap_pending: bool,
    saved_cursor: Option<((usize, usize), Attr)>,
    /// Cursor saved by DECSET 1049 when the alternate screen was entered.
    saved_1049: Option<(usize, usize)>,
    state: State,
    params: Vec<Option<u32>>,
    current: Option<u32>,
    intermediates: Vec<u8>,
    private: Option<u8>,
    osc: Vec<u8>,
    osc_overflow: bool,
    utf8: Utf8,
    title: Option<String>,
    cwd: Option<String>,
    replies: VecDeque<Vec<u8>>,
    replies_enabled: bool,
    scrollback_limit: usize,
}

impl Emulator {
    /// Creates a screen of `cols` x `rows`, clamped to 1..=1000.
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.clamp(1, MAX_DIMENSION);
        let rows = rows.clamp(1, MAX_DIMENSION);
        Self {
            cols,
            rows,
            primary: Screen::new(cols, rows),
            alt: Screen::new(cols, rows),
            alt_active: false,
            pen: Attr::default(),
            modes: Modes::default(),
            top: 0,
            bottom: rows - 1,
            tabs: tab_stops(cols),
            wrap_pending: false,
            saved_cursor: None,
            saved_1049: None,
            state: State::Ground,
            params: Vec::new(),
            current: None,
            intermediates: Vec::new(),
            private: None,
            osc: Vec::new(),
            osc_overflow: false,
            utf8: Utf8::default(),
            title: None,
            cwd: None,
            replies: VecDeque::new(),
            replies_enabled: true,
            scrollback_limit: DEFAULT_SCROLLBACK,
        }
    }

    /// Feeds raw bytes from the gateway. Partial sequences carry over to the next call.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.byte(byte);
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    /// Visible rows of the active screen, top first.
    pub fn screen_rows(&self) -> &[Row] {
        &self.active().rows
    }

    /// Lines that scrolled off the top of the primary screen, oldest first.
    pub fn scrollback(&self) -> &VecDeque<Row> {
        &self.primary.scrollback
    }

    /// Cursor (column, row), zero-based.
    pub fn cursor(&self) -> (usize, usize) {
        self.active().cursor
    }

    pub fn modes(&self) -> Modes {
        self.modes
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Working directory reported by the shell (OSC 7 or OSC 9;9), if any.
    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    /// Enables or disables reply generation. Replies made while disabled are dropped.
    pub fn set_replies_enabled(&mut self, enabled: bool) {
        self.replies_enabled = enabled;
        if !enabled {
            self.replies.clear();
        }
    }

    /// Returns and clears queued replies (bytes to send back to the gateway).
    pub fn take_replies(&mut self) -> Vec<Vec<u8>> {
        self.replies.drain(..).collect()
    }

    pub fn set_scrollback_limit(&mut self, lines: usize) {
        self.scrollback_limit = lines;
        while self.primary.scrollback.len() > lines {
            self.primary.scrollback.pop_front();
        }
    }

    /// Changes the size. Content is cut or padded; lines are not reflowed.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.clamp(1, MAX_DIMENSION);
        let rows = rows.clamp(1, MAX_DIMENSION);
        for screen in [&mut self.primary, &mut self.alt] {
            for row in &mut screen.rows {
                row.resize(cols, Cell::default());
            }
            screen.rows.resize(rows, blank_row(cols, Attr::default()));
            screen.cursor = (screen.cursor.0.min(cols - 1), screen.cursor.1.min(rows - 1));
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bottom = rows - 1;
        self.tabs = tab_stops(cols);
        self.wrap_pending = false;
    }

    /// Returns the emulator to power-on state at the current size. Used before a snapshot replay
    /// after a reconnect, so the snapshot replaces the screen instead of being appended to it.
    pub fn reset(&mut self) {
        let scrollback_limit = self.scrollback_limit;
        let replies_enabled = self.replies_enabled;
        *self = Self::new(self.cols, self.rows);
        self.scrollback_limit = scrollback_limit;
        self.replies_enabled = replies_enabled;
    }

    /// Plain text of the visible rows, one line per row, trailing spaces removed. Used for copy.
    pub fn plain_text(&self) -> String {
        self.screen_rows()
            .iter()
            .map(|row| row_text(row, 0, row.len()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Text between two visible cells, inclusive, in reading order. Out-of-range positions are
    /// clamped. Lines are joined with `\n`.
    pub fn selection_text(&self, start: (usize, usize), end: (usize, usize)) -> String {
        let rows = self.screen_rows();
        if rows.is_empty() {
            return String::new();
        }
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let last_row = rows.len() - 1;
        let mut lines = Vec::new();
        let first = start.1.min(last_row);
        let last = end.1.min(last_row);
        for (y, row) in rows.iter().enumerate().take(last + 1).skip(first) {
            let from = if y == start.1 {
                start.0.min(row.len())
            } else {
                0
            };
            let to = if y == end.1 {
                (end.0 + 1).min(row.len())
            } else {
                row.len()
            };
            lines.push(row_text(row, from, to.max(from)));
        }
        lines.join("\n")
    }

    fn active(&self) -> &Screen {
        if self.alt_active {
            &self.alt
        } else {
            &self.primary
        }
    }

    fn active_mut(&mut self) -> &mut Screen {
        if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        }
    }

    fn byte(&mut self, byte: u8) {
        match self.state {
            State::Ground => self.ground(byte),
            State::OscString => match byte {
                0x07 => self.finish_osc(),
                0x1B => self.state = State::OscEscape,
                0x18 | 0x1A => self.state = State::Ground,
                _ => self.push_osc(byte),
            },
            State::OscEscape => {
                if byte == b'\\' {
                    self.finish_osc();
                } else {
                    self.state = State::Escape;
                    self.escape(byte);
                }
            }
            State::StringIgnore => match byte {
                0x1B => self.state = State::StringEscape,
                0x18 | 0x1A => self.state = State::Ground,
                _ => {}
            },
            State::StringEscape => {
                if byte == b'\\' {
                    self.state = State::Ground;
                } else {
                    self.state = State::Escape;
                    self.escape(byte);
                }
            }
            _ => self.sequence(byte),
        }
    }

    fn ground(&mut self, byte: u8) {
        if self.utf8.pending() {
            if (0x80..=0xBF).contains(&byte) {
                if let Some(ch) = self.utf8.push(byte) {
                    self.print(ch);
                }
                return;
            }
            // The sequence was cut short: show a replacement and handle this byte normally.
            self.utf8.reset();
            self.print('\u{FFFD}');
        }
        match byte {
            0x1B => {
                self.state = State::Escape;
                self.intermediates.clear();
                self.private = None;
            }
            0x00..=0x1F | 0x7F => self.control(byte),
            0x20..=0x7E => self.print(byte as char),
            0x80..=0xFF => {
                if !self.utf8.start(byte) {
                    self.print('\u{FFFD}');
                }
            }
        }
    }

    /// Handles a byte inside an escape, CSI or other sequence that is not a string.
    fn sequence(&mut self, byte: u8) {
        if byte < 0x20 {
            match byte {
                0x1B => {
                    self.state = State::Escape;
                    self.intermediates.clear();
                    self.private = None;
                }
                0x18 | 0x1A => self.state = State::Ground,
                _ => self.control(byte),
            }
            return;
        }
        match self.state {
            State::Escape => self.escape(byte),
            State::EscapeIntermediate => match byte {
                0x20..=0x2F => self.intermediates.push(byte),
                0x30..=0x7E => {
                    self.state = State::Ground;
                    // Charset designators and friends are consumed without effect.
                    self.esc_dispatch(byte);
                }
                _ => self.state = State::Ground,
            },
            State::CsiEntry => match byte {
                0x30..=0x39 | 0x3B => {
                    self.state = State::CsiParam;
                    self.param_byte(byte);
                }
                0x3C..=0x3F => {
                    self.private = Some(byte);
                    self.state = State::CsiParam;
                }
                0x20..=0x2F => {
                    self.intermediates.push(byte);
                    self.state = State::CsiIntermediate;
                }
                0x40..=0x7E => self.csi_final(byte),
                _ => self.state = State::Ground,
            },
            State::CsiParam => match byte {
                0x30..=0x3B => self.param_byte(byte),
                0x3C..=0x3F => self.state = State::CsiIgnore,
                0x20..=0x2F => {
                    self.intermediates.push(byte);
                    self.state = State::CsiIntermediate;
                }
                0x40..=0x7E => self.csi_final(byte),
                _ => self.state = State::Ground,
            },
            State::CsiIntermediate => match byte {
                0x20..=0x2F => self.intermediates.push(byte),
                0x30..=0x3F => self.state = State::CsiIgnore,
                0x40..=0x7E => self.csi_final(byte),
                _ => self.state = State::Ground,
            },
            State::CsiIgnore => {
                if (0x40..=0x7E).contains(&byte) {
                    self.state = State::Ground;
                }
            }
            _ => self.state = State::Ground,
        }
    }

    fn escape(&mut self, byte: u8) {
        match byte {
            0x5B => {
                self.params.clear();
                self.current = None;
                self.intermediates.clear();
                self.private = None;
                self.state = State::CsiEntry;
            }
            0x5D => {
                self.osc.clear();
                self.osc_overflow = false;
                self.state = State::OscString;
            }
            0x50 | 0x58 | 0x5E | 0x5F => self.state = State::StringIgnore,
            0x20..=0x2F => {
                self.intermediates.clear();
                self.intermediates.push(byte);
                self.state = State::EscapeIntermediate;
            }
            0x30..=0x7E => {
                self.state = State::Ground;
                self.esc_dispatch(byte);
            }
            _ => self.state = State::Ground,
        }
    }

    fn param_byte(&mut self, byte: u8) {
        match byte {
            b'0'..=b'9' => {
                let digit = u32::from(byte - b'0');
                let value = self
                    .current
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(digit);
                self.current = Some(value.min(65_535));
            }
            b';' | b':' => {
                if self.params.len() < MAX_CSI_PARAMS {
                    self.params.push(self.current.take());
                } else {
                    self.current = None;
                }
            }
            _ => {}
        }
    }

    fn finish_params(&mut self) {
        if (self.current.is_some() || !self.params.is_empty()) && self.params.len() < MAX_CSI_PARAMS
        {
            self.params.push(self.current.take());
        }
    }

    /// Argument `index` if present and non-zero, otherwise `default`.
    fn arg(&self, index: usize, default: usize) -> usize {
        match self.params.get(index) {
            Some(Some(value)) if *value > 0 => *value as usize,
            _ => default,
        }
    }

    /// Raw argument (zero is kept) for commands where 0 means something.
    fn raw_arg(&self, index: usize) -> Option<u32> {
        self.params.get(index).copied().flatten()
    }

    fn push_osc(&mut self, byte: u8) {
        if self.osc.len() >= MAX_OSC_BYTES {
            self.osc_overflow = true;
            return;
        }
        self.osc.push(byte);
    }

    fn finish_osc(&mut self) {
        self.state = State::Ground;
        if self.osc_overflow {
            return;
        }
        let payload = std::mem::take(&mut self.osc);
        let Some(split) = payload.iter().position(|&b| b == b';') else {
            return;
        };
        let code = &payload[..split];
        let data = String::from_utf8_lossy(&payload[split + 1..]).into_owned();
        match code {
            b"0" | b"2" => {
                let title: String = data
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_TITLE_CHARS)
                    .collect();
                self.title = Some(title);
            }
            b"7" => {
                if let Some(path) = file_url_path(&data) {
                    self.cwd = Some(path);
                }
            }
            b"9" => {
                // ConEmu style: OSC 9;9;<path>. The first ';' was consumed above.
                if let Some(rest) = data.strip_prefix("9;") {
                    let path = rest.trim().trim_matches('"');
                    if path.starts_with('/') && path.len() <= MAX_CWD_BYTES {
                        self.cwd = Some(path.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    fn control(&mut self, byte: u8) {
        match byte {
            0x08 => {
                let (x, y) = self.cursor();
                self.goto(x.saturating_sub(1), y);
            }
            0x09 => self.tab(),
            0x0A..=0x0C => self.index(),
            0x0D => {
                let (_, y) = self.cursor();
                self.goto(0, y);
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, final_byte: u8) {
        if !self.intermediates.is_empty() {
            // ESC ( B and similar designators.
            return;
        }
        match final_byte {
            b'7' => {
                let cursor = self.cursor();
                self.saved_cursor = Some((cursor, self.pen));
            }
            b'8' => {
                if let Some((cursor, pen)) = self.saved_cursor {
                    self.pen = pen;
                    self.goto(cursor.0, cursor.1);
                }
            }
            b'D' => self.index(),
            b'E' => {
                let (_, y) = self.cursor();
                self.goto(0, y);
                self.index();
            }
            b'M' => self.reverse_index(),
            b'c' => self.reset(),
            _ => {}
        }
    }

    fn csi_final(&mut self, final_byte: u8) {
        self.finish_params();
        self.state = State::Ground;
        let private = self.private;
        let (x, y) = self.cursor();
        match (private, final_byte) {
            (None, b'A') => {
                let n = self.arg(0, 1);
                self.goto(x, y.saturating_sub(n));
            }
            (None, b'B') | (None, b'e') => {
                let n = self.arg(0, 1);
                self.goto(x, y + n);
            }
            (None, b'C') | (None, b'a') => {
                let n = self.arg(0, 1);
                self.goto(x + n, y);
            }
            (None, b'D') => {
                let n = self.arg(0, 1);
                self.goto(x.saturating_sub(n), y);
            }
            (None, b'E') => {
                let n = self.arg(0, 1);
                self.goto(0, y + n);
            }
            (None, b'F') => {
                let n = self.arg(0, 1);
                self.goto(0, y.saturating_sub(n));
            }
            (None, b'G') | (None, b'`') => {
                let n = self.arg(0, 1);
                self.goto(n - 1, y);
            }
            (None, b'd') => {
                let n = self.arg(0, 1);
                self.goto(x, n - 1);
            }
            (None, b'H') | (None, b'f') => {
                let row = self.arg(0, 1) - 1;
                let col = self.arg(1, 1) - 1;
                self.cup(col, row);
            }
            (None, b'J') => self.erase_display(self.raw_arg(0).unwrap_or(0)),
            (None, b'K') => self.erase_line(self.raw_arg(0).unwrap_or(0)),
            (None, b'L') => self.insert_lines(self.arg(0, 1)),
            (None, b'M') => self.delete_lines(self.arg(0, 1)),
            (None, b'@') => self.insert_chars(self.arg(0, 1)),
            (None, b'P') => self.delete_chars(self.arg(0, 1)),
            (None, b'X') => self.erase_chars(self.arg(0, 1)),
            (None, b'S') => self.scroll_up_region(self.arg(0, 1)),
            (None, b'T') => self.scroll_down_region(self.arg(0, 1)),
            (None, b'm') => self.sgr(),
            (None, b'r') => self.set_region(),
            (None, b's') => {
                let cursor = self.cursor();
                self.saved_cursor = Some((cursor, self.pen));
            }
            (None, b'u') => {
                if let Some((cursor, pen)) = self.saved_cursor {
                    self.pen = pen;
                    self.goto(cursor.0, cursor.1);
                }
            }
            // ANSI modes (for example IRM) are not needed by the MVP and are ignored.
            (None, b'h') | (None, b'l') => {}
            (Some(b'?'), b'h') => self.set_private_modes(true),
            (Some(b'?'), b'l') => self.set_private_modes(false),
            (None, b'n') => self.device_status(false),
            (Some(b'?'), b'n') => self.device_status(true),
            (None, b'c') if self.raw_arg(0).unwrap_or(0) == 0 => {
                self.reply(b"\x1b[?62;22c".to_vec());
            }
            _ => {}
        }
    }

    fn reply(&mut self, bytes: Vec<u8>) {
        if self.replies_enabled && self.replies.len() < MAX_REPLIES {
            self.replies.push_back(bytes);
        }
    }

    fn device_status(&mut self, private: bool) {
        match self.raw_arg(0).unwrap_or(0) {
            5 => self.reply(b"\x1b[0n".to_vec()),
            6 => {
                let (x, y) = self.cursor();
                let row = y + 1;
                let col = x + 1;
                let reply = if private {
                    format!("\x1b[?{row};{col}R")
                } else {
                    format!("\x1b[{row};{col}R")
                };
                self.reply(reply.into_bytes());
            }
            _ => {}
        }
    }

    fn print(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        if self.wrap_pending {
            self.wrap_pending = false;
            if self.modes.autowrap {
                let (_, y) = self.cursor();
                self.goto(0, y);
                self.index();
            }
        }
        let (x, y) = self.cursor();
        let cell = Cell { ch, attr: self.pen };
        if let Some(slot) = self
            .active_mut()
            .rows
            .get_mut(y)
            .and_then(|row| row.get_mut(x))
        {
            *slot = cell;
        }
        if x + 1 < self.cols {
            self.goto(x + 1, y);
        } else if self.modes.autowrap {
            self.wrap_pending = true;
        }
    }

    /// Moves the cursor, clamped to the screen, and cancels a pending wrap.
    fn goto(&mut self, x: usize, y: usize) {
        self.wrap_pending = false;
        let (cols, rows) = (self.cols, self.rows);
        self.active_mut().cursor = (x.min(cols - 1), y.min(rows - 1));
    }

    /// CUP/HVP: origin mode makes rows relative to the scroll region.
    fn cup(&mut self, col: usize, row: usize) {
        if self.modes.origin {
            let top = self.top;
            let bottom = self.bottom;
            self.goto(col, (top + row).min(bottom));
        } else {
            self.goto(col, row);
        }
    }

    /// Line feed: moves down, scrolling the region at its bottom margin.
    fn index(&mut self) {
        let (x, y) = self.cursor();
        if y == self.bottom {
            self.scroll_up_region(1);
        } else if y + 1 < self.rows {
            self.goto(x, y + 1);
        }
    }

    fn reverse_index(&mut self) {
        let (x, y) = self.cursor();
        if y == self.top {
            self.scroll_down_region(1);
        } else if y > 0 {
            self.goto(x, y - 1);
        }
    }

    fn tab(&mut self) {
        let (x, y) = self.cursor();
        let next = (x + 1..self.cols)
            .find(|&column| self.tabs.get(column).copied().unwrap_or(false))
            .unwrap_or(self.cols - 1);
        self.goto(next, y);
    }

    fn scroll_up_region(&mut self, n: usize) {
        let top = self.top;
        let bottom = self.bottom;
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        let keep_history = !self.alt_active && top == 0;
        let limit = self.scrollback_limit;
        let screen = self.active_mut();
        for _ in 0..n.min(bottom - top + 1) {
            let removed = screen.rows.remove(top);
            if keep_history {
                screen.scrollback.push_back(removed);
                while screen.scrollback.len() > limit {
                    screen.scrollback.pop_front();
                }
            }
            screen.rows.insert(bottom, blank_row(cols, erase));
        }
    }

    fn scroll_down_region(&mut self, n: usize) {
        let top = self.top;
        let bottom = self.bottom;
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        let screen = self.active_mut();
        for _ in 0..n.min(bottom - top + 1) {
            screen.rows.remove(bottom);
            screen.rows.insert(top, blank_row(cols, erase));
        }
    }

    fn insert_lines(&mut self, n: usize) {
        let (_, y) = self.cursor();
        if y < self.top || y > self.bottom {
            return;
        }
        let bottom = self.bottom;
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        let screen = self.active_mut();
        for _ in 0..n.min(bottom - y + 1) {
            screen.rows.remove(bottom);
            screen.rows.insert(y, blank_row(cols, erase));
        }
        self.goto(0, y);
    }

    fn delete_lines(&mut self, n: usize) {
        let (_, y) = self.cursor();
        if y < self.top || y > self.bottom {
            return;
        }
        let bottom = self.bottom;
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        let screen = self.active_mut();
        for _ in 0..n.min(bottom - y + 1) {
            screen.rows.remove(y);
            screen.rows.insert(bottom, blank_row(cols, erase));
        }
        self.goto(0, y);
    }

    fn delete_chars(&mut self, n: usize) {
        let (x, y) = self.cursor();
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        if let Some(row) = self.active_mut().rows.get_mut(y) {
            let count = n.min(cols - x);
            row.drain(x..x + count);
            row.extend(std::iter::repeat_n(
                Cell {
                    ch: ' ',
                    attr: erase,
                },
                count,
            ));
        }
    }

    fn insert_chars(&mut self, n: usize) {
        let (x, y) = self.cursor();
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        if let Some(row) = self.active_mut().rows.get_mut(y) {
            let count = n.min(cols - x);
            row.truncate(cols - count);
            for _ in 0..count {
                row.insert(
                    x,
                    Cell {
                        ch: ' ',
                        attr: erase,
                    },
                );
            }
        }
    }

    fn erase_chars(&mut self, n: usize) {
        let (x, y) = self.cursor();
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        if let Some(row) = self.active_mut().rows.get_mut(y) {
            for cell in row.iter_mut().skip(x).take(n.min(cols - x)) {
                *cell = Cell {
                    ch: ' ',
                    attr: erase,
                };
            }
        }
    }

    fn erase_line(&mut self, mode: u32) {
        let (x, y) = self.cursor();
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        let (from, to) = match mode {
            0 => (x, cols),
            1 => (0, x + 1),
            2 => (0, cols),
            _ => return,
        };
        if let Some(row) = self.active_mut().rows.get_mut(y) {
            for cell in row.iter_mut().take(to).skip(from) {
                *cell = Cell {
                    ch: ' ',
                    attr: erase,
                };
            }
        }
    }

    fn erase_display(&mut self, mode: u32) {
        let (_, y) = self.cursor();
        match mode {
            0 => {
                self.erase_line(0);
                self.clear_rows(y + 1, self.rows);
            }
            1 => {
                self.clear_rows(0, y);
                self.erase_line(1);
            }
            2 => self.clear_rows(0, self.rows),
            3 => {
                self.clear_rows(0, self.rows);
                self.primary.scrollback.clear();
            }
            _ => {}
        }
    }

    fn clear_rows(&mut self, from: usize, to: usize) {
        let cols = self.cols;
        let erase = erase_attr(self.pen);
        let screen = self.active_mut();
        for row in screen.rows.iter_mut().take(to).skip(from) {
            *row = blank_row(cols, erase);
        }
    }

    fn set_region(&mut self) {
        let top = self.arg(0, 1) - 1;
        let bottom = self.arg(1, self.rows) - 1;
        if top < bottom && bottom < self.rows {
            self.top = top;
            self.bottom = bottom;
            let home_row = if self.modes.origin { top } else { 0 };
            self.goto(0, home_row);
        }
    }

    fn set_private_modes(&mut self, on: bool) {
        let values: Vec<u32> = self.params.iter().map(|p| p.unwrap_or(0)).collect();
        for value in values {
            match value {
                1 => self.modes.application_cursor = on,
                6 => {
                    self.modes.origin = on;
                    self.goto(0, if on { self.top } else { 0 });
                }
                7 => self.modes.autowrap = on,
                25 => self.modes.cursor_visible = on,
                47 | 1047 => self.switch_alt(on, false),
                1049 => self.switch_alt(on, true),
                1000 | 1002 | 1003 | 1006 => {
                    self.modes.mouse_requested = on;
                    if value == 1002 || value == 1003 {
                        self.modes.mouse_drag = on;
                    }
                    if value == 1006 {
                        self.modes.mouse_sgr = on;
                    }
                }
                1004 => self.modes.focus_events = on,
                2004 => self.modes.bracketed_paste = on,
                _ => {}
            }
        }
    }

    fn switch_alt(&mut self, on: bool, save_cursor: bool) {
        if on == self.alt_active {
            return;
        }
        if on {
            if save_cursor {
                self.saved_1049 = Some(self.primary.cursor);
            }
            self.alt_active = true;
            self.modes.alt_screen = true;
            self.alt = Screen::new(self.cols, self.rows);
            self.top = 0;
            self.bottom = self.rows - 1;
            self.wrap_pending = false;
        } else {
            self.alt_active = false;
            self.modes.alt_screen = false;
            self.top = 0;
            self.bottom = self.rows - 1;
            self.wrap_pending = false;
            if save_cursor && let Some((x, y)) = self.saved_1049.take() {
                self.goto(x, y);
            }
        }
    }

    fn sgr(&mut self) {
        let mut params: Vec<u32> = self.params.iter().map(|p| p.unwrap_or(0)).collect();
        if params.is_empty() {
            params.push(0);
        }
        let mut i = 0;
        while i < params.len() {
            let value = params[i];
            match value {
                0 => self.pen = Attr::default(),
                1 => self.pen.bold = true,
                2 => self.pen.dim = true,
                3 => self.pen.italic = true,
                4 => self.pen.underline = true,
                7 => self.pen.reverse = true,
                22 => {
                    self.pen.bold = false;
                    self.pen.dim = false;
                }
                23 => self.pen.italic = false,
                24 => self.pen.underline = false,
                27 => self.pen.reverse = false,
                30..=37 => self.pen.fg = Color::Indexed((value - 30) as u8),
                39 => self.pen.fg = Color::Default,
                40..=47 => self.pen.bg = Color::Indexed((value - 40) as u8),
                49 => self.pen.bg = Color::Default,
                90..=97 => self.pen.fg = Color::Indexed((value - 90 + 8) as u8),
                100..=107 => self.pen.bg = Color::Indexed((value - 100 + 8) as u8),
                38 | 48 => {
                    let (color, used) = extended_colour(&params[i + 1..]);
                    if let Some(color) = color {
                        if value == 38 {
                            self.pen.fg = color;
                        } else {
                            self.pen.bg = color;
                        }
                    }
                    i += used;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// Reads `5;n` (256 colours) or `2;r;g;b` (truecolor) after 38/48. Returns the colour and the
/// number of parameters consumed.
fn extended_colour(rest: &[u32]) -> (Option<Color>, usize) {
    match rest.first() {
        Some(5) => (
            rest.get(1).map(|&n| Color::Indexed(n.min(255) as u8)),
            rest.len().min(2),
        ),
        Some(2) if rest.len() >= 4 => (
            Some(Color::Rgb(
                rest[1].min(255) as u8,
                rest[2].min(255) as u8,
                rest[3].min(255) as u8,
            )),
            4,
        ),
        Some(2) => (None, rest.len()),
        _ => (None, 0),
    }
}

fn row_text(row: &Row, from: usize, to: usize) -> String {
    let mut text: String = row.iter().take(to).skip(from).map(|cell| cell.ch).collect();
    while text.ends_with(' ') {
        text.pop();
    }
    text
}

/// Path from `file://host/path` (percent-decoded). Anything else is rejected.
fn file_url_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let raw = &rest[slash..];
    if raw.len() > MAX_CWD_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(raw.len());
    let input = raw.as_bytes();
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%' && i + 2 < input.len() {
            let hex = std::str::from_utf8(&input[i + 1..i + 3]).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            bytes.push(input[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    if path.chars().any(char::is_control) {
        return None;
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(emu: &Emulator, row: usize) -> String {
        row_text(&emu.screen_rows()[row], 0, emu.size().0)
    }

    #[test]
    fn plain_text_and_wrapping_fill_the_screen_and_wrap_at_the_edge() {
        let mut emu = Emulator::new(5, 3);
        emu.feed(b"hello world");
        assert_eq!(text(&emu, 0), "hello");
        assert_eq!(text(&emu, 1), " worl");
        assert_eq!(text(&emu, 2), "d");
        assert_eq!(emu.cursor(), (1, 2));
    }

    #[test]
    fn crlf_moves_to_the_next_line_and_backspace_steps_back() {
        let mut emu = Emulator::new(10, 3);
        emu.feed(b"ab\r\ncd\x08X");
        assert_eq!(text(&emu, 0), "ab");
        assert_eq!(text(&emu, 1), "cX");
    }

    #[test]
    fn scrolling_at_the_bottom_moves_lines_into_scrollback_with_a_limit() {
        let mut emu = Emulator::new(4, 2);
        emu.set_scrollback_limit(2);
        emu.feed(b"1\r\n2\r\n3\r\n4\r\n");
        assert_eq!(text(&emu, 0), "4");
        assert_eq!(text(&emu, 1), "");
        let history: Vec<String> = emu
            .scrollback()
            .iter()
            .map(|row| row_text(row, 0, 4))
            .collect();
        assert_eq!(
            history,
            vec!["2".to_owned(), "3".to_owned()],
            "oldest line dropped"
        );
    }

    #[test]
    fn sgr_colours_and_attributes_are_applied_to_printed_cells() {
        let mut emu = Emulator::new(20, 2);
        emu.feed(b"\x1b[1;3;4;7;31;42mA\x1b[0m\x1b[38;5;200mB\x1b[48;2;1;2;3mC\x1b[90mD");
        let row = &emu.screen_rows()[0];
        assert_eq!(row[0].ch, 'A');
        assert!(
            row[0].attr.bold && row[0].attr.italic && row[0].attr.underline && row[0].attr.reverse
        );
        assert_eq!(row[0].attr.fg, Color::Indexed(1));
        assert_eq!(row[0].attr.bg, Color::Indexed(2));
        assert_eq!(
            row[1].attr,
            Attr {
                fg: Color::Indexed(200),
                ..Attr::default()
            }
        );
        assert_eq!(row[2].attr.bg, Color::Rgb(1, 2, 3));
        assert_eq!(row[3].attr.fg, Color::Indexed(8), "bright black");
    }

    #[test]
    fn sgr_22_23_24_27_and_39_49_reset_single_attributes() {
        let mut emu = Emulator::new(10, 1);
        emu.feed(b"\x1b[1;2;3;4;7;31;41mA\x1b[22;23;24;27;39;49mB");
        let row = &emu.screen_rows()[0];
        assert!(!row[1].attr.bold && !row[1].attr.dim && !row[1].attr.italic);
        assert!(!row[1].attr.underline && !row[1].attr.reverse);
        assert_eq!(row[1].attr.fg, Color::Default);
        assert_eq!(row[1].attr.bg, Color::Default);
    }

    #[test]
    fn alternate_screen_keeps_primary_content_and_restores_the_cursor() {
        let mut emu = Emulator::new(6, 2);
        emu.feed(b"main\x1b[?1049h\x1b[2Jalt");
        assert!(emu.modes().alt_screen);
        assert_eq!(text(&emu, 0), "alt");
        emu.feed(b"\x1b[?1049l");
        assert!(!emu.modes().alt_screen);
        assert_eq!(text(&emu, 0), "main");
        assert_eq!(emu.cursor(), (4, 0), "cursor restored to where it was");
        assert!(emu.scrollback().is_empty(), "alt screen keeps no history");
    }

    #[test]
    fn scroll_region_limits_scrolling_to_its_rows() {
        let mut emu = Emulator::new(3, 4);
        emu.feed(b"a\r\nb\r\nc\r\nd");
        emu.feed(b"\x1b[2;3r\x1b[3;1H\r\nX");
        assert_eq!(text(&emu, 0), "a");
        assert_eq!(text(&emu, 3), "d", "rows outside the region stay put");
        assert_eq!(text(&emu, 2), "X");
    }

    #[test]
    fn erase_insert_and_delete_follow_the_cursor() {
        let mut emu = Emulator::new(6, 3);
        emu.feed(b"abcdef\x1b[1;3H\x1b[K");
        assert_eq!(text(&emu, 0), "ab");
        emu.feed(b"\x1b[1;1Hxyz\x1b[1;2H\x1b[P");
        assert_eq!(text(&emu, 0), "xz");
        emu.feed(b"\x1b[1;2H\x1b[@Q");
        assert_eq!(text(&emu, 0), "xQz");
        emu.feed(b"\x1b[2J\x1b[2;1HLINE\x1b[1;1H\x1b[L");
        assert_eq!(text(&emu, 1), "");
        assert_eq!(text(&emu, 2), "LINE");
    }

    #[test]
    fn cursor_save_and_restore_work_with_both_sequence_forms() {
        let mut emu = Emulator::new(10, 5);
        emu.feed(b"\x1b[3;4H\x1b7\x1b[1;1H\x1b8");
        assert_eq!(emu.cursor(), (3, 2));
        emu.feed(b"\x1b[2;2H\x1b[s\x1b[5;5H\x1b[u");
        assert_eq!(emu.cursor(), (1, 1));
    }

    #[test]
    fn private_modes_track_cursor_keys_paste_and_cursor_visibility() {
        let mut emu = Emulator::new(10, 2);
        emu.feed(b"\x1b[?1h\x1b[?2004h\x1b[?25l");
        let modes = emu.modes();
        assert!(modes.application_cursor && modes.bracketed_paste && !modes.cursor_visible);
        emu.feed(b"\x1b[?1l\x1b[?2004l\x1b[?25h\x1b[?1000h");
        let modes = emu.modes();
        assert!(!modes.application_cursor && !modes.bracketed_paste && modes.cursor_visible);
        assert!(modes.mouse_requested, "mouse mode is recognised");
    }

    #[test]
    fn device_status_and_attributes_produce_replies_that_can_be_disabled() {
        let mut emu = Emulator::new(10, 5);
        emu.feed(b"\x1b[3;4H\x1b[6n\x1b[5n\x1b[c");
        let replies: Vec<String> = emu
            .take_replies()
            .into_iter()
            .map(|bytes| String::from_utf8(bytes).unwrap())
            .collect();
        assert_eq!(replies, vec!["\x1b[3;4R", "\x1b[0n", "\x1b[?62;22c"]);

        emu.set_replies_enabled(false);
        emu.feed(b"\x1b[6n");
        assert!(emu.take_replies().is_empty(), "no replies during replay");
    }

    #[test]
    fn osc_title_cwd_and_conemu_cwd_are_read_and_sanitised() {
        let mut emu = Emulator::new(10, 2);
        emu.feed(b"\x1b]0;my title\x07");
        assert_eq!(emu.title(), Some("my title"));
        emu.feed(b"\x1b]2;tab\x1b\\");
        assert_eq!(emu.title(), Some("tab"), "ST (ESC \\) terminates the title");
        emu.feed(b"\x1b]7;file://host/home/u/my%20dir\x07");
        assert_eq!(emu.cwd(), Some("/home/u/my dir"));
        emu.feed(b"\x1b]9;9;\"/srv/work\"\x07");
        assert_eq!(emu.cwd(), Some("/srv/work"));
        emu.feed(b"\x1b]7;http://evil/x\x07");
        assert_eq!(emu.cwd(), Some("/srv/work"), "non-file URLs are ignored");
    }

    #[test]
    fn utf8_split_across_reads_is_kept_whole() {
        let mut emu = Emulator::new(10, 1);
        let euro = "€".as_bytes();
        emu.feed(&euro[..1]);
        emu.feed(&euro[1..2]);
        emu.feed(&euro[2..]);
        emu.feed("ok".as_bytes());
        assert_eq!(text(&emu, 0), "€ok");
    }

    #[test]
    fn invalid_utf8_shows_a_replacement_and_recovers() {
        let mut emu = Emulator::new(10, 1);
        emu.feed(&[0xE2, 0x82, b'A']);
        assert_eq!(text(&emu, 0), "\u{FFFD}A");
    }

    #[test]
    fn csi_split_across_reads_is_parsed_once_complete() {
        let mut emu = Emulator::new(10, 3);
        emu.feed(b"\x1b[");
        emu.feed(b"2;");
        emu.feed(b"3H");
        assert_eq!(emu.cursor(), (2, 1));
    }

    #[test]
    fn osc_split_across_reads_and_overlong_payloads_do_not_leak_into_text() {
        let mut emu = Emulator::new(10, 1);
        emu.feed(b"\x1b]0;par");
        emu.feed(b"tial\x07ok");
        assert_eq!(emu.title(), Some("partial"));
        assert_eq!(text(&emu, 0), "ok");

        let mut long = b"\x1b]0;".to_vec();
        long.extend(std::iter::repeat_n(b'x', MAX_OSC_BYTES * 2));
        long.push(0x07);
        emu.feed(&long);
        assert!(emu.title().is_some_and(|t| t.len() <= MAX_TITLE_CHARS));
    }

    #[test]
    fn resize_keeps_content_and_clamps_the_cursor() {
        let mut emu = Emulator::new(10, 4);
        emu.feed(b"hello\x1b[4;9H");
        emu.resize(3, 2);
        assert_eq!(emu.size(), (3, 2));
        assert_eq!(text(&emu, 0), "hel");
        assert_eq!(emu.cursor(), (2, 1));
        emu.resize(8, 3);
        assert_eq!(emu.screen_rows().len(), 3);
        assert_eq!(emu.screen_rows()[0].len(), 8);
    }

    #[test]
    fn full_reset_clears_content_modes_and_the_pen_but_keeps_size() {
        let mut emu = Emulator::new(6, 3);
        emu.feed(b"\x1b[31mabc\x1b[?25l\x1b[?2004h");
        emu.reset();
        assert_eq!(emu.size(), (6, 3));
        assert_eq!(text(&emu, 0), "");
        assert!(emu.modes().cursor_visible && !emu.modes().bracketed_paste);
        emu.feed(b"x");
        assert_eq!(emu.screen_rows()[0][0].attr, Attr::default());
    }

    #[test]
    fn selection_and_plain_text_export_visible_content() {
        let mut emu = Emulator::new(5, 2);
        emu.feed(b"abc  \r\n12345");
        assert_eq!(emu.plain_text(), "abc\n12345");
        assert_eq!(emu.selection_text((1, 0), (2, 1)), "bc\n123");
        assert_eq!(
            emu.selection_text((2, 1), (1, 0)),
            "bc\n123",
            "reversed ends"
        );
    }

    #[test]
    fn shell_style_output_with_colours_and_clears_renders_as_expected() {
        let mut emu = Emulator::new(20, 3);
        emu.feed(b"\x1b[1;32muser@host\x1b[0m:\x1b[1;34m~/src\x1b[0m$ ls\r\n");
        emu.feed(b"\x1b[0Kfile.txt\r\n");
        assert_eq!(text(&emu, 0), "user@host:~/src$ ls");
        assert_eq!(text(&emu, 1), "file.txt");
        assert_eq!(emu.screen_rows()[0][0].attr.fg, Color::Indexed(2));
    }

    #[test]
    fn garbage_streams_never_panic_and_stay_within_limits() {
        // Deterministic pseudo-random bytes, including every control byte and truncated UTF-8.
        let mut seed: u32 = 0x1234_5678;
        let mut emu = Emulator::new(7, 5);
        for round in 0..200 {
            let mut chunk = Vec::with_capacity(512);
            for _ in 0..512 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                chunk.push((seed >> 16) as u8);
            }
            emu.feed(&chunk);
            if round % 17 == 0 {
                emu.resize(1 + (seed as usize % 12), 1 + (seed as usize % 9));
            }
            assert!(emu.scrollback().len() <= DEFAULT_SCROLLBACK);
            let (cols, rows) = emu.size();
            assert_eq!(emu.screen_rows().len(), rows);
            assert!(emu.screen_rows().iter().all(|row| row.len() == cols));
            let (x, y) = emu.cursor();
            assert!(x < cols && y < rows);
            assert!(emu.take_replies().len() <= MAX_REPLIES);
        }
    }

    #[test]
    fn oversized_parameters_are_capped_and_do_not_overflow() {
        let mut emu = Emulator::new(10, 5);
        emu.feed(b"\x1b[99999999999999999999;99999999999999999999H");
        assert_eq!(emu.cursor(), (9, 4));
        emu.feed(b"\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20H");
        assert_eq!(emu.cursor().1, 0);
    }
}
