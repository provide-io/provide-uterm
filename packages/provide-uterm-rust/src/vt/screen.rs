// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The screen: state, accessors, modes, margins, charsets and reports.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use super::charsets::Charset;
use super::{
    cell_width, Char, Cursor, Margins, DECAWM, DECCOLM, DECOM, DECSCNM, DECTCEM, MAX_DIMENSION,
};

/// A callback receiving text from a [`Screen`].
pub type TextSink = Box<dyn FnMut(&str) + Send>;

/// The explicitly stored cells of one line, by column.
pub(super) type Row = BTreeMap<i64, Char>;

/// The columns DECCOLM switches to.
const WIDE_COLUMNS: i64 = 132;

/// Cursor state captured by DECSC, mirroring pyte's `Savepoint`.
#[derive(Clone, Debug)]
pub(super) struct Savepoint {
    pub(super) cursor: Cursor,
    pub(super) g0: Charset,
    pub(super) g1: Charset,
    pub(super) shifted: bool,
    pub(super) origin: bool,
    pub(super) wrap: bool,
}

/// An in-memory matrix of characters representing a terminal display,
/// mirroring `pyte.screens.Screen`.
///
/// The buffer is sparse: unset cells render as spaces with default attributes
/// (in reverse video while DECSCNM is set).
pub struct Screen {
    pub(crate) keep_index: bool,
    /// Receives the responses the terminal would write back to the attached
    /// process (DA / DSR reports).
    pub write_process_input: Option<TextSink>,

    /// Handed each row, as plain text without its trailing blanks, that
    /// scrolls off the top of the main screen: the rows a terminal would keep
    /// in its scrollback. See [`Screen::index`].
    pub scrolled_off: Option<TextSink>,

    pub(super) columns: i64,
    pub(super) lines: i64,
    pub(super) buffer: BTreeMap<i64, Row>,
    pub(super) mode: BTreeSet<i64>,
    pub(super) margins: Option<Margins>,
    pub(super) title: String,
    pub(super) icon_name: String,
    /// Whether G1 is shifted in.
    pub(super) shifted: bool,
    pub(super) g0_charset: Charset,
    pub(super) g1_charset: Charset,
    pub(super) tabstops: BTreeSet<i64>,
    pub(super) cursor: Cursor,
    pub(super) savepoints: VecDeque<Savepoint>,
    /// The width DECCOLM replaced.
    pub(super) saved_columns: Option<i64>,
    /// Records a charset designation since the last reset: G1 powers on as DEC
    /// graphics, so a program that designated it so itself leaves the same
    /// sets as one that never touched G1.
    pub(super) designated: bool,
}

impl fmt::Debug for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Screen")
            .field("columns", &self.columns)
            .field("lines", &self.lines)
            .field("cursor", &self.cursor)
            .field("mode", &self.mode)
            .field("margins", &self.margins)
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

impl Screen {
    /// Creates a screen in its initial state. Each dimension is clamped to
    /// 1..=[`MAX_DIMENSION`].
    #[must_use]
    pub fn new(columns: i64, lines: i64) -> Self {
        let mut screen = Self {
            keep_index: false,
            write_process_input: None,
            scrolled_off: None,
            columns: clamp_dimension(columns),
            lines: clamp_dimension(lines),
            buffer: BTreeMap::new(),
            mode: BTreeSet::new(),
            margins: None,
            title: String::new(),
            icon_name: String::new(),
            shifted: false,
            g0_charset: Charset::Latin1,
            g1_charset: Charset::Vt100,
            tabstops: BTreeSet::new(),
            cursor: Cursor::default(),
            savepoints: VecDeque::new(),
            saved_columns: None,
            designated: false,
        };
        screen.reset();
        screen
    }

    /// The current number of columns.
    #[must_use]
    pub fn columns(&self) -> i64 {
        self.columns
    }

    /// The current number of lines.
    #[must_use]
    pub fn lines(&self) -> i64 {
        self.lines
    }

    /// The current cursor state.
    #[must_use]
    pub fn cursor(&self) -> &Cursor {
        &self.cursor
    }

    /// The terminal title set via OSC.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The icon name set via OSC.
    #[must_use]
    pub fn icon_name(&self) -> &str {
        &self.icon_name
    }

    /// The DECSTBM scrolling region, if one is set.
    #[must_use]
    pub fn margins(&self) -> Option<Margins> {
        self.margins
    }

    /// The currently set terminal modes, ascending. Private (DEC) modes appear
    /// shifted left by 5, as in pyte.
    #[must_use]
    pub fn modes(&self) -> Vec<i64> {
        self.mode.iter().copied().collect()
    }

    /// Whether `mode` is set. Private (DEC) modes are shifted left by 5, as
    /// [`modes`](Screen::modes) reports them.
    #[must_use]
    pub fn has_mode(&self, mode: i64) -> bool {
        self.mode.contains(&mode)
    }

    /// The designators of the G0 and G1 sets (`B`, `0`, `U` or `V`) and
    /// whether G1 is shifted in.
    #[must_use]
    pub fn charsets(&self) -> (&'static str, &'static str, bool) {
        (self.g0_charset.code(), self.g1_charset.code(), self.shifted)
    }

    /// Whether the stream has designated a character set since the last reset.
    #[must_use]
    pub fn charsets_designated(&self) -> bool {
        self.designated
    }

    /// The current tab stop columns, ascending.
    #[must_use]
    pub fn tab_stops(&self) -> Vec<i64> {
        self.tabstops.iter().copied().collect()
    }

    /// The character unset cells render as: a space with default colors,
    /// reversed while DECSCNM screen-wide reverse video is on.
    #[must_use]
    pub fn default_char(&self) -> Char {
        Char {
            reverse: self.has_mode(DECSCNM),
            ..Char::default()
        }
    }

    /// The stored line `y`, created when absent, as pyte's defaultdict does.
    pub(super) fn line_mut(&mut self, y: i64) -> &mut Row {
        self.buffer.entry(y).or_default()
    }

    /// The rendered cell at 0-based (y, x): the stored cell, or the default
    /// character when unset. Never materializes a line.
    #[must_use]
    pub fn at(&self, y: i64, x: i64) -> Char {
        self.buffer
            .get(&y)
            .and_then(|line| line.get(&x))
            .cloned()
            .unwrap_or_else(|| self.default_char())
    }

    /// A read-only view of the sparse cell buffer.
    #[must_use]
    pub fn buffer(&self) -> BufferView<'_> {
        BufferView { screen: self }
    }

    /// The screen lines as strings. Wide characters occupy two columns, so
    /// lines containing them have fewer characters than columns.
    ///
    /// Takes `&mut self` because, like pyte's `display` property, it
    /// materializes every screen row, which a later
    /// [`delete_lines`](Screen::delete_lines) can observe.
    pub fn display(&mut self) -> Vec<String> {
        (0..self.lines).map(|y| self.row_text(y)).collect()
    }

    /// One row as [`display`](Screen::display) renders it.
    pub(super) fn row_text(&mut self, y: i64) -> String {
        let columns = self.columns;
        let line = self.line_mut(y);
        let mut text = String::with_capacity(usize::try_from(columns).unwrap_or(0));
        let mut is_wide = false;
        for x in 0..columns {
            if is_wide {
                // The stub cell after a wide character.
                is_wide = false;
                continue;
            }
            let data = line.get(&x).map_or(" ", |cell| cell.data.as_str());
            is_wide = !data.is_empty() && cell_width(data) == 2;
            text.push_str(data);
        }
        text
    }

    /// Restores the initial state: buffer cleared, margins and modes reset,
    /// tab stops every 8 columns, cursor homed with default attributes.
    /// Savepoints survive a reset, exactly as in pyte.
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.margins = None;
        self.mode = BTreeSet::from([DECAWM, DECTCEM]);
        self.title.clear();
        self.icon_name.clear();
        self.shifted = false;
        self.g0_charset = Charset::Latin1;
        self.g1_charset = Charset::Vt100;
        self.designated = false;
        self.tabstops = (8..self.columns).step_by(8).collect();
        self.cursor = Cursor::default();
        self.cursor_position(0, 0);
        self.saved_columns = None;
    }

    /// Changes the screen size. Extra lines are clipped from the top, extra
    /// columns from the right; margins are reset to the full screen. 0 keeps
    /// the corresponding current dimension; others are clamped to
    /// 1..=[`MAX_DIMENSION`].
    ///
    /// As in pyte, shrinking does not move the cursor, which may be left
    /// outside the screen until it is next addressed or moved.
    pub fn resize(&mut self, lines: i64, columns: i64) {
        let sized = |new, current| match new {
            0 => current,
            _ => clamp_dimension(new),
        };
        let lines = sized(lines, self.lines);
        let columns = sized(columns, self.columns);
        if lines == self.lines && columns == self.columns {
            return;
        }

        if lines < self.lines {
            self.save_cursor();
            self.cursor_position(0, 0);
            self.delete_lines(self.lines - lines); // Drop lines from the top.
            self.restore_cursor();
        }

        if columns < self.columns {
            let clipped = columns..self.columns;
            for line in self.buffer.values_mut() {
                line.retain(|x, _| !clipped.contains(x));
            }
        }

        self.lines = lines;
        self.columns = columns;
        self.set_margins(&[]);
    }

    /// Selects the scrolling region (DECSTBM) from optional 1-based top and
    /// bottom lines; with no arguments, or a top of 0 and no bottom, the
    /// margins reset to the whole screen.
    pub fn set_margins(&mut self, params: &[i64]) {
        // 0 corresponds to CSI r with no parameters.
        if matches!(params, [] | [0]) {
            self.margins = None;
            return;
        }

        let (current_top, current_bottom) = self.margins_or_screen();
        let clamp = |line: i64| line.saturating_sub(1).min(self.lines - 1).max(0);
        let top = params.first().map_or(current_top, |&line| clamp(line));
        let bottom = params.get(1).map_or(current_bottom, |&line| clamp(line));

        // Regions of fewer than 2 lines are ignored, as pyte does despite
        // programs that rely on 1-line regions.
        if bottom - top >= 1 {
            self.margins = Some(Margins { top, bottom });
            // The cursor moves home when the scrolling region changes.
            self.cursor_position(0, 0);
        }
    }

    /// The scrolling region's top and bottom, defaulting to the whole screen.
    pub(super) fn margins_or_screen(&self) -> (i64, i64) {
        self.margins
            .map_or((0, self.lines - 1), |m| (m.top, m.bottom))
    }

    /// Sets the given modes; `private` selects the DEC private mode space
    /// (`CSI ? ... h`), shifting each mode code left by 5.
    pub fn set_mode(&mut self, private: bool, modes: &[i64]) {
        let modes = stored_modes(private, modes);
        self.mode.extend(modes.iter().copied());

        // DECCOLM erases the screen and homes the cursor.
        if modes.contains(&DECCOLM) {
            self.saved_columns = Some(self.columns);
            self.resize(0, WIDE_COLUMNS);
            self.erase_in_display(2);
            self.cursor_position(0, 0);
        }

        // DECOM homes the cursor (VT520 manual).
        if modes.contains(&DECOM) {
            self.cursor_position(0, 0);
        }

        if modes.contains(&DECSCNM) {
            self.reverse_stored_cells(true);
            self.select_graphic_rendition(&[7]); // +reverse
        }

        if modes.contains(&DECTCEM) {
            self.cursor.hidden = false;
        }
    }

    /// Resets the given modes; see [`set_mode`](Screen::set_mode).
    pub fn reset_mode(&mut self, private: bool, modes: &[i64]) {
        let modes = stored_modes(private, modes);
        for mode in &modes {
            self.mode.remove(mode);
        }

        if modes.contains(&DECCOLM) {
            if self.columns == WIDE_COLUMNS {
                if let Some(columns) = self.saved_columns {
                    self.resize(0, columns);
                    self.saved_columns = None;
                }
            }
            self.erase_in_display(2);
            self.cursor_position(0, 0);
        }

        if modes.contains(&DECOM) {
            self.cursor_position(0, 0);
        }

        if modes.contains(&DECSCNM) {
            self.reverse_stored_cells(false);
            self.select_graphic_rendition(&[27]); // -reverse
        }

        if modes.contains(&DECTCEM) {
            self.cursor.hidden = true;
        }
    }

    /// Marks every stored cell as reversed or not.
    fn reverse_stored_cells(&mut self, reverse: bool) {
        for cell in self.buffer.values_mut().flat_map(Row::values_mut) {
            cell.reverse = reverse;
        }
    }

    /// Defines the G0 (`(`) or G1 (`)`) charset. Unknown codes leave the sets
    /// alone, but still count as a designation.
    pub fn define_charset(&mut self, code: &str, mode: &str) {
        self.designated = true;
        let Some(charset) = Charset::from_code(code) else {
            return;
        };
        match mode {
            "(" => self.g0_charset = charset,
            ")" => self.g1_charset = charset,
            _ => {}
        }
    }

    /// Selects the G0 character set.
    pub fn shift_in(&mut self) {
        self.shifted = false;
    }

    /// Selects the G1 character set.
    pub fn shift_out(&mut self) {
        self.shifted = true;
    }

    /// Sets the terminal title (OSC 2 / OSC 0).
    pub fn set_title(&mut self, title: &str) {
        title.clone_into(&mut self.title);
    }

    /// Sets the icon name (OSC 1 / OSC 0).
    pub fn set_icon_name(&mut self, name: &str) {
        name.clone_into(&mut self.icon_name);
    }

    /// A stub, as in pyte: the bell changes no screen state.
    pub fn bell(&mut self) {}

    /// Fills the screen with uppercase E's (DECALN), preserving existing cell
    /// attributes.
    pub fn alignment_display(&mut self) {
        let default = self.default_char();
        for y in 0..self.lines {
            for x in 0..self.columns {
                let cell = self.line_mut(y).entry(x);
                "E".clone_into(&mut cell.or_insert_with(|| default.clone()).data);
            }
        }
    }

    /// Reports the terminal identity (primary DA only, as VT102). Private
    /// requests are ignored.
    pub fn report_device_attributes(&mut self, mode: i64, private: bool) {
        if mode == 0 && !private {
            self.reply("\x1b[?6c");
        }
    }

    /// Reports terminal status (5) or cursor position (6); other modes are a
    /// noop.
    pub fn report_device_status(&mut self, mode: i64) {
        match mode {
            5 => self.reply("\x1b[0n"),
            6 => {
                let x = self.cursor.x + 1;
                let mut y = self.cursor.y + 1;
                // Origin mode selects line numbering.
                if let Some(m) = self.margins {
                    if self.has_mode(DECOM) {
                        y -= m.top;
                    }
                }
                self.reply(&format!("\x1b[{y};{x}R"));
            }
            _ => {}
        }
    }

    fn reply(&mut self, data: &str) {
        if let Some(sink) = self.write_process_input.as_mut() {
            sink(data);
        }
    }
}

/// A dimension a screen can take.
fn clamp_dimension(n: i64) -> i64 {
    n.clamp(1, MAX_DIMENSION)
}

/// Mode codes as the mode set stores them: private ones shifted left by 5, by
/// a multiplication that cannot wrap onto another mode.
fn stored_modes(private: bool, modes: &[i64]) -> Vec<i64> {
    let factor = if private { 1 << 5 } else { 1 };
    modes
        .iter()
        .map(|mode| mode.saturating_mul(factor))
        .collect()
}

/// Read access to a screen's sparse cell matrix.
#[derive(Clone, Copy, Debug)]
pub struct BufferView<'a> {
    screen: &'a Screen,
}

impl BufferView<'_> {
    /// The rendered cell at 0-based (y, x).
    #[must_use]
    pub fn at(&self, y: i64, x: i64) -> Char {
        self.screen.at(y, x)
    }

    /// The row indices that have explicitly stored cells or were materialized
    /// by screen operations, ascending.
    #[must_use]
    pub fn rows(&self) -> Vec<i64> {
        self.screen.buffer.keys().copied().collect()
    }

    /// The column indices explicitly stored in row `y`, ascending; empty when
    /// the row is not stored. Cells not listed render as the default.
    #[must_use]
    pub fn stored_columns(&self, y: i64) -> Vec<i64> {
        self.screen
            .buffer
            .get(&y)
            .map(|line| line.keys().copied().collect())
            .unwrap_or_default()
    }
}
