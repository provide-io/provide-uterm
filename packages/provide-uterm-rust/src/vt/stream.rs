// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The escape-sequence parser, mirroring `pyte.streams.Stream`.

use super::Screen;

// Control characters recognized by the stream (`pyte.control`).
const NUL: char = '\x00';
const BEL: char = '\x07';
const BS: char = '\x08';
const HT: char = '\x09';
const LF: char = '\x0a';
const VT: char = '\x0b';
const FF: char = '\x0c';
const CR: char = '\x0d';
const SO: char = '\x0e';
const SI: char = '\x0f';
const CAN: char = '\x18';
const SUB: char = '\x1a';
const ESC: char = '\x1b';
const DEL: char = '\x7f';
const CSI_C1: char = '\u{9b}';
const ST_C1: char = '\u{9c}';
const OSC_C1: char = '\u{9d}';

/// The largest value a CSI parameter takes.
const MAX_PARAM: i64 = 9999;

/// The most parameters one CSI sequence collects; further ones are dropped.
const MAX_PARAMS: usize = 4096;

/// The longest OSC parameter collected, in UTF-8 bytes. What does not fit is
/// dropped, so an unterminated sequence cannot grow without end.
const MAX_OSC_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    Sharp,
    Percent,
    /// After ESC ( or ESC ), which the state holds.
    Charset(char),
    Csi,
    CsiDollar,
    OscCode,
    OscParam,
}

/// A state machine that parses terminal input and dispatches events to a
/// [`Screen`].
///
/// Parser state persists between [`feed`](Stream::feed) calls, so a sequence
/// may be split across chunks; feed one stream's input to one screen.
#[derive(Clone, Debug)]
pub struct Stream {
    /// Mirrors `pyte.Stream.use_utf8` (default true): while set, SO/SI and
    /// ESC ( / ESC ) charset selection are ignored.
    pub use_utf8: bool,

    taking_plain_text: bool,
    state: State,

    // CSI collection.
    csi_params: Vec<i64>,
    csi_current: i64,
    csi_private: bool,

    // OSC collection.
    osc_code: char,
    osc_param: String,
    osc_esc: bool,
}

impl Default for Stream {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `c` must go through the state machine rather than being drawn as
/// part of a plain-text run.
fn is_special(c: char) -> bool {
    matches!(c, NUL | ESC | DEL | CSI_C1 | OSC_C1) || is_basic(c)
}

/// Whether `c` is a basic control character with a direct screen handler.
fn is_basic(c: char) -> bool {
    (BEL..=SI).contains(&c)
}

impl Stream {
    /// Creates a stream at ground state, in UTF-8 mode.
    #[must_use]
    pub fn new() -> Self {
        Self {
            use_utf8: true,
            taking_plain_text: true,
            state: State::Ground,
            csi_params: Vec::new(),
            csi_current: 0,
            csi_private: false,
            osc_code: NUL,
            osc_param: String::new(),
            osc_esc: false,
        }
    }

    /// Consumes a chunk of input, advancing parser state as necessary.
    ///
    /// Maximal runs of plain text go to [`Screen::draw`] as single batches,
    /// exactly like pyte's regex fast path. The batch boundaries are
    /// observable, because a draw stops at an unprintable character.
    pub fn feed(&mut self, screen: &mut Screen, data: &str) {
        let mut rest = data;
        while !rest.is_empty() {
            if self.taking_plain_text {
                let end = rest.find(is_special).unwrap_or(rest.len());
                let (plain, tail) = rest.split_at_checked(end).unwrap_or((rest, ""));
                if plain.is_empty() {
                    self.taking_plain_text = false;
                } else {
                    screen.draw(plain);
                    rest = tail;
                }
            } else {
                let mut chars = rest.chars();
                if let Some(c) = chars.next() {
                    self.taking_plain_text = self.send(screen, c);
                }
                rest = chars.as_str();
            }
        }
    }

    /// Advances the state machine by one character, reporting whether the
    /// parser is back at ground (allowing the plain-text fast path).
    pub(super) fn send(&mut self, screen: &mut Screen, c: char) -> bool {
        match self.state {
            State::Ground => self.ground(screen, c),
            State::Escape => self.escape(screen, c),
            State::Sharp => {
                if c == '8' {
                    screen.alignment_display();
                }
                self.state = State::Ground;
            }
            State::Charset(slot) => {
                if !self.use_utf8 {
                    let mut code = [0; 4];
                    let mut mode = [0; 4];
                    screen.define_charset(c.encode_utf8(&mut code), slot.encode_utf8(&mut mode));
                }
                self.state = State::Ground;
            }
            // ESC % (select other charset) is a noop for text streams, and an
            // XTerm CSI ... $ sequence skips one character and bails.
            State::Percent | State::CsiDollar => self.state = State::Ground,
            State::Csi => self.csi(screen, c),
            State::OscCode => self.osc_begin(c),
            State::OscParam => self.osc(screen, c),
        }
        self.state == State::Ground
    }

    /// Handles a special character in the ground state.
    fn ground(&mut self, screen: &mut Screen, c: char) {
        match c {
            ESC => self.state = State::Escape,
            // Shifts are ignored in UTF-8 mode.
            SI | SO if self.use_utf8 => {}
            c if is_basic(c) => dispatch_basic(screen, c),
            CSI_C1 => self.enter_csi(),
            OSC_C1 => self.state = State::OscCode,
            NUL | DEL => {}
            c => screen.draw(c.encode_utf8(&mut [0; 4])),
        }
    }

    /// Handles the character following ESC.
    fn escape(&mut self, screen: &mut Screen, c: char) {
        match c {
            '[' => self.enter_csi(),
            ']' => self.state = State::OscCode,
            '#' => self.state = State::Sharp,
            '%' => self.state = State::Percent,
            '(' | ')' => self.state = State::Charset(c),
            _ => {
                dispatch_escape(screen, c);
                self.state = State::Ground;
            }
        }
    }

    /// Resets CSI collection and enters the CSI state.
    fn enter_csi(&mut self) {
        self.csi_params.clear();
        self.csi_current = 0;
        self.csi_private = false;
        self.state = State::Csi;
    }

    /// Handles one character of a control sequence.
    fn csi(&mut self, screen: &mut Screen, c: char) {
        match c {
            '?' => self.csi_private = true,
            // Control characters allowed, and executed, inside a sequence.
            BEL..=CR => dispatch_basic(screen, c),
            // Secondary DA is not supported.
            ' ' | '>' => {}
            // CAN/SUB abort the sequence; the character itself is drawn.
            CAN | SUB => {
                screen.draw(c.encode_utf8(&mut [0; 4]));
                self.state = State::Ground;
            }
            '0'..='9' => {
                // Stop growing once past the cap, so it cannot overflow.
                if self.csi_current <= MAX_PARAM {
                    let digit = i64::from(u32::from(c) - u32::from('0'));
                    self.csi_current = self.csi_current * 10 + digit;
                }
            }
            '$' => self.state = State::CsiDollar,
            _ => {
                if self.csi_params.len() < MAX_PARAMS {
                    self.csi_params.push(self.csi_current.min(MAX_PARAM));
                }
                if c == ';' {
                    self.csi_current = 0;
                } else {
                    dispatch_csi(screen, c, &self.csi_params, self.csi_private);
                    self.state = State::Ground;
                }
            }
        }
    }

    /// Handles the character after ESC ]: the OSC command code.
    fn osc_begin(&mut self, c: char) {
        // Reset/set palette is not implemented.
        if c == 'R' || c == 'P' {
            self.state = State::Ground;
            return;
        }
        self.osc_code = c;
        self.osc_param.clear();
        self.osc_esc = false;
        self.state = State::OscParam;
    }

    /// Accumulates the OSC parameter until a terminator (BEL or ST).
    fn osc(&mut self, screen: &mut Screen, c: char) {
        if self.osc_esc {
            self.osc_esc = false;
            if c == '\\' {
                self.osc_dispatch(screen);
            } else {
                self.collect_osc(&[ESC, c]);
            }
            return;
        }
        match c {
            ESC => self.osc_esc = true,
            ST_C1 | BEL => self.osc_dispatch(screen),
            _ => self.collect_osc(&[c]),
        }
    }

    /// Adds characters to the OSC parameter: all of them, or none when they do
    /// not fit.
    fn collect_osc(&mut self, chars: &[char]) {
        let size: usize = chars.iter().map(|c| c.len_utf8()).sum();
        if self.osc_param.len() + size <= MAX_OSC_BYTES {
            self.osc_param.extend(chars);
        }
    }

    /// Fires the collected OSC command and returns to ground.
    fn osc_dispatch(&mut self, screen: &mut Screen) {
        // Drop the leading ";" separator: pyte drops the first code point
        // whatever it is.
        let mut chars = self.osc_param.chars();
        chars.next();
        let param = chars.as_str();
        if matches!(self.osc_code, '0' | '1') {
            screen.set_icon_name(param);
        }
        if matches!(self.osc_code, '0' | '2') {
            screen.set_title(param);
        }
        self.state = State::Ground;
    }
}

/// Executes a basic control character.
fn dispatch_basic(screen: &mut Screen, c: char) {
    match c {
        BEL => screen.bell(),
        BS => screen.backspace(),
        HT => screen.tab(),
        LF | VT | FF => screen.line_feed(),
        CR => screen.carriage_return(),
        SO => screen.shift_out(),
        SI => screen.shift_in(),
        _ => {}
    }
}

/// Executes a non-CSI escape sequence; unknown ones are ignored.
fn dispatch_escape(screen: &mut Screen, c: char) {
    match c {
        'c' => screen.reset(),          // RIS
        'D' => screen.index(),          // IND
        'E' => screen.line_feed(),      // NEL
        'H' => screen.set_tab_stop(),   // HTS
        'M' => screen.reverse_index(),  // RI
        '7' => screen.save_cursor(),    // DECSC
        '8' => screen.restore_cursor(), // DECRC
        _ => {}
    }
}

/// The final characters that have a private (`?`) form: ED, EL, DA, SM and RM.
const PRIVATE_FINALS: [char; 5] = ['J', 'K', 'c', 'h', 'l'];

/// Executes a CSI sequence; unknown final characters are ignored, as is a
/// private sequence with no private form (`ESC [ ? 4 m` asks a question, it
/// does not underline). Surplus parameters are discarded, missing ones default
/// to 0.
fn dispatch_csi(screen: &mut Screen, last: char, params: &[i64], private: bool) {
    if private && !PRIVATE_FINALS.contains(&last) {
        return;
    }
    let first = params.first().copied().unwrap_or(0);
    let second = params.get(1).copied().unwrap_or(0);
    match last {
        '@' => screen.insert_characters(first),                 // ICH
        'A' => screen.cursor_up(first),                         // CUU
        'B' | 'e' => screen.cursor_down(first),                 // CUD, VPR
        'C' | 'a' => screen.cursor_forward(first),              // CUF, HPR
        'D' => screen.cursor_back(first),                       // CUB
        'E' => screen.cursor_down1(first),                      // CNL
        'F' => screen.cursor_up1(first),                        // CPL
        'G' | '\'' => screen.cursor_to_column(first),           // CHA, HPA
        'H' | 'f' => screen.cursor_position(first, second),     // CUP, HVP
        'J' => screen.erase_in_display(first),                  // ED
        'K' => screen.erase_in_line(first, private),            // EL
        'L' => screen.insert_lines(first),                      // IL
        'M' => screen.delete_lines(first),                      // DL
        'P' => screen.delete_characters(first),                 // DCH
        'X' => screen.erase_characters(first),                  // ECH
        'c' => screen.report_device_attributes(first, private), // DA
        'd' => screen.cursor_to_line(first),                    // VPA
        'g' => screen.clear_tab_stop(first),                    // TBC
        'h' => screen.set_mode(private, params),                // SM
        'l' => screen.reset_mode(private, params),              // RM
        'm' => screen.select_graphic_rendition(params),         // SGR
        'n' => screen.report_device_status(first),              // DSR
        'r' => screen.set_margins(params),                      // DECSTBM
        _ => {}
    }
}
