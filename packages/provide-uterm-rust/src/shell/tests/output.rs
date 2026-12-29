// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use proptest::prelude::*;

use super::*;

fn rows(rows: &[&[&str]]) -> Vec<Vec<String>> {
    let cells = |row: &&[&str]| row.iter().map(|&cell| cell.to_owned()).collect();
    rows.iter().map(cells).collect()
}

#[test]
fn messages() {
    assert_eq!(error_msg("bad"), "\x1b[31merror:\x1b[0m bad\r\n");
    assert_eq!(info_msg("some info"), "\x1b[2msome info\x1b[0m\r\n");
    assert_eq!(success_msg("done"), "\x1b[32mdone\x1b[0m\r\n");
    assert_eq!(heading("T"), "\x1b[1m\x1b[36mT\x1b[0m\r\n");
}

#[test]
fn key_values() {
    assert_eq!(fmt_kv("k", "v", 5), "  \x1b[2mk    \x1b[0mv\r\n");
    // A key wider than the column is not cut.
    assert_eq!(fmt_kv("longkey", "v", 3), "  \x1b[2mlongkey\x1b[0mv\r\n");
}

#[test]
fn tables() {
    assert_eq!(
        fmt_table::<Vec<String>>(&[], None),
        info_msg("(no results)")
    );
    let data = rows(&[&["alice", "admin"], &["bob", "viewer"]]);
    assert_eq!(
        fmt_table(&data, None),
        "  alice  admin \r\n  bob    viewer\r\n"
    );
    assert_eq!(
        fmt_table(&data, Some(&["name", "a role"])),
        "  \x1b[1mname \x1b[0m  \x1b[1ma role\x1b[0m\r\n  -----  ------\r\n  \
         alice  admin \r\n  bob    viewer\r\n"
    );
    // No headers are none at all, as an empty tuple is in Python.
    assert_eq!(fmt_table(&data, Some(&[])), fmt_table(&data, None));
}

proptest! {
    #[test]
    fn table_lines_are_equally_wide(
        data in prop::collection::vec(prop::collection::vec("[a-zé中]{0,6}", 1..4), 1..6),
        headers in prop::option::of(prop::collection::vec("[a-z]{1,9}", 1..4)),
    ) {
        let headers: Option<Vec<&str>> =
            headers.as_ref().map(|h| h.iter().map(String::as_str).collect());
        let table = fmt_table(&data, headers.as_deref());
        let plain = table.replace(BOLD, "").replace(RESET, "");
        let lines: Vec<&str> = plain.strip_suffix("\r\n").unwrap().split("\r\n").collect();
        prop_assert_eq!(lines.len(), data.len() + headers.map_or(0, |_| 2));
        let width = lines[0].chars().count();
        prop_assert!(lines.iter().all(|line| line.chars().count() == width), "{:?}", lines);
    }
}
