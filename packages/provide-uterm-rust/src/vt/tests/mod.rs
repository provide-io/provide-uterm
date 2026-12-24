// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ports of the Go package's unit tests.

mod screen;
mod screen_editing;
mod sgr;
mod stream;
mod tables;

use super::{Screen, Stream};

/// A fresh 80x24 screen fed `data`.
fn feed_new(data: &str) -> Screen {
    feed_sized(80, 24, data)
}

/// A fresh screen of the given size fed `data`.
fn feed_sized(columns: i64, lines: i64, data: &str) -> Screen {
    let mut screen = Screen::new(columns, lines);
    feed(&mut screen, data);
    screen
}

/// Feeds `data` through a fresh stream.
fn feed(screen: &mut Screen, data: &str) {
    Stream::new().feed(screen, data);
}

/// Asserts that line `y` is `want` padded with spaces to 80 characters.
#[track_caller]
fn want_line(screen: &mut Screen, y: usize, want: &str) {
    assert_eq!(screen.display()[y], format!("{want:<80}"), "line {y}");
}

#[track_caller]
fn want_cursor(screen: &Screen, x: i64, y: i64) {
    let cursor = screen.cursor();
    assert_eq!((cursor.x, cursor.y), (x, y), "cursor (x, y)");
}
