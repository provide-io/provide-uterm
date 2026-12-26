// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! ANSI output helpers. Lines end in CRLF, as a terminal wants them.

/// Resets all attributes.
pub const RESET: &str = "\x1b[0m";
/// Bold.
pub const BOLD: &str = "\x1b[1m";
/// Dim.
pub const DIM: &str = "\x1b[2m";
/// Green foreground.
pub const GREEN: &str = "\x1b[32m";
/// Yellow foreground.
pub const YELLOW: &str = "\x1b[33m";
/// Red foreground.
pub const RED: &str = "\x1b[31m";
/// Cyan foreground.
pub const CYAN: &str = "\x1b[36m";
/// Blue foreground.
pub const BLUE: &str = "\x1b[34m";
/// Magenta foreground.
pub const MAGENTA: &str = "\x1b[35m";
/// Erases the screen and homes the cursor.
pub const CLEAR_SCREEN: &str = "\x1b[2J\x1b[H";
/// The command prompt.
pub const PROMPT: &str = "\x1b[32m❯\x1b[0m ";
/// The startup banner.
pub const BANNER: &str =
    "\x1b[1m\x1b[36mushell\x1b[0m \x1b[2m— a small command shell in your terminal\x1b[0m\r\n\
    \x1b[2mType \x1b[0mhelp\x1b[2m for available commands.\x1b[0m\r\n\r\n";

/// The key column of [`fmt_kv`] lines in help and `env` output.
pub const DEFAULT_KV_WIDTH: usize = 20;

/// What somebody else wrote, without what a terminal would obey.
pub(super) fn plain(text: &str) -> String {
    text.replace(char::is_control, "\u{fffd}")
}

/// A red `error:` line.
#[must_use]
pub fn error_msg(text: &str) -> String {
    format!("{RED}error:{RESET} {text}\r\n")
}

/// A dim informational line.
#[must_use]
pub fn info_msg(text: &str) -> String {
    format!("{DIM}{text}{RESET}\r\n")
}

/// A green success line.
#[must_use]
pub fn success_msg(text: &str) -> String {
    format!("{GREEN}{text}{RESET}\r\n")
}

/// A bold cyan heading line.
#[must_use]
pub fn heading(text: &str) -> String {
    format!("{BOLD}{CYAN}{text}{RESET}\r\n")
}

/// `text` padded on the right to `width` characters.
fn pad(text: &str, width: usize) -> String {
    let missing = width.saturating_sub(text.chars().count());
    let mut out = String::with_capacity(text.len() + missing);
    out.push_str(text);
    out.extend(std::iter::repeat_n(' ', missing));
    out
}

/// A key/value line, the key padded to `width` characters.
#[must_use]
pub fn fmt_kv(key: &str, value: &str, width: usize) -> String {
    format!("  {DIM}{}{RESET}{value}\r\n", pad(key, width))
}

/// A fixed-width table, with a bold header and a rule when `headers` is given
/// and not empty.
///
/// The table has as many columns as the shortest row, or header, has cells:
/// the reference zips them, and drops the rest.
#[must_use]
pub fn fmt_table<R: AsRef<[String]>>(rows: &[R], headers: Option<&[&str]>) -> String {
    let headers = headers.filter(|headers| !headers.is_empty());
    let Some(columns) = rows.iter().map(|row| row.as_ref().len()).min() else {
        return info_msg("(no results)");
    };
    let columns = headers.map_or(columns, |headers| columns.min(headers.len()));

    let mut widths = vec![0; columns];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row.as_ref()) {
            *width = cell.chars().count().max(*width);
        }
    }
    let mut out = String::new();
    let mut line = |cells: Vec<String>| {
        out.push_str("  ");
        out.push_str(&cells.join("  "));
        out.push_str("\r\n");
    };
    if let Some(headers) = headers {
        for (width, header) in widths.iter_mut().zip(headers) {
            *width = header.chars().count().max(*width);
        }
        let cells = headers.iter().zip(&widths);
        line(
            cells
                .map(|(header, &width)| format!("{BOLD}{}{RESET}", pad(header, width)))
                .collect(),
        );
        line(widths.iter().map(|&width| "-".repeat(width)).collect());
    }
    for row in rows {
        let cells = row.as_ref().iter().zip(&widths);
        line(cells.map(|(cell, &width)| pad(cell, width)).collect());
    }
    out
}
