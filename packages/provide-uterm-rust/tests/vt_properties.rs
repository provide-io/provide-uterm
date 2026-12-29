// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the terminal emulator over arbitrary input: no panic, the
//! cursor and the display stay within the screen, and where a chunk boundary
//! falls does not matter.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used)]

use proptest::prelude::*;
use provide_uterm::vt::{cell_width, Screen, Stream, MAX_DIMENSION};

/// Pieces of terminal output, hostile and ordinary. `printable` replaces free
/// text with characters that never cut a draw short.
fn token(printable: bool) -> BoxedStrategy<String> {
    // Outside an OSC the C1 terminator is itself unprintable.
    let osc = if printable {
        "\x1b\\][012RP;]{1,3}[a-z\x1b]{0,5}(\x07|\x1b\\\\|)"
    } else {
        "\x1b\\][012RP;]{1,3}[a-z\x1b]{0,5}(\x07|\x1b\\\\|\u{9c}|)"
    };
    let text = if printable {
        // One column, two columns, and combining marks.
        "[ -~é─ﾊ你界\u{300}-\u{310}]{0,12}".boxed()
    } else {
        any::<String>().boxed()
    };
    let number = prop_oneof![
        4 => (0u32..45).prop_map(|n| n.to_string()),
        1 => "[0-9]{0,30}",
    ];
    let params = prop::collection::vec(number, 0..6).prop_map(|p| p.join(";"));
    prop_oneof![
        3 => text,
        5 => (prop::bool::weighted(0.2), params, "[@A-HJ-MPXa-hlmnr'$z]")
            .prop_map(|(private, params, last)| {
                format!("\x1b[{}{params}{last}", if private { "?" } else { "" })
            }),
        1 => prop::sample::select(vec!["\x1b[?3h", "\x1b[?3l", "\x1b[?5h", "\x1b[?6h",
            "\x1b[?7l", "\x1b[?7h", "\x1b[4h", "\x1b[20h", "\x1b[?25l", "\x1b[?1049h"])
            .prop_map(str::to_owned),
        2 => "\x1b[cDEHM78]",
        1 => "\x1b[()#%][0BUV8Z]",
        1 => osc,
        2 => "[\x07-\x0f\x00\x7f\u{9b}\u{9d}]{1,3}",
    ]
    .boxed()
}

fn output(printable: bool) -> impl Strategy<Value = String> {
    prop::collection::vec(token(printable), 0..40).prop_map(|tokens| tokens.concat())
}

/// Everything observable about a screen.
#[derive(Debug, PartialEq)]
struct State {
    screen: String,
    cells: Vec<String>,
    stored: Vec<(i64, Vec<i64>)>,
    display: Vec<String>,
}

fn state(s: &mut Screen) -> State {
    let stored = s.buffer().rows();
    State {
        screen: format!(
            "{:?}",
            (
                (s.columns(), s.lines(), s.cursor(), s.modes(), s.margins()),
                (s.title(), s.icon_name(), s.tab_stops()),
                (s.charsets(), s.charsets_designated()),
            )
        ),
        cells: (0..s.lines())
            .flat_map(|y| (0..=s.columns()).map(move |x| (y, x)))
            .map(|(y, x)| format!("{:?}", s.at(y, x)))
            .collect(),
        stored: stored
            .into_iter()
            .map(|y| (y, s.buffer().stored_columns(y)))
            .collect(),
        display: s.display(),
    }
}

/// The screen after `chunks`, and what it wrote back.
fn drive(size: (i64, i64), use_utf8: bool, chunks: &[&str]) -> Screen {
    let mut screen = Screen::new(size.0, size.1);
    let mut stream = Stream::new();
    stream.use_utf8 = use_utf8;
    for chunk in chunks {
        stream.feed(&mut screen, chunk);
    }
    screen
}

/// `text` cut at each of `cuts` that is a character boundary `allowed` accepts.
fn split<'a>(
    text: &'a str,
    cuts: &[prop::sample::Index],
    allowed: fn(&str) -> bool,
) -> Vec<&'a str> {
    let mut at: Vec<usize> = cuts
        .iter()
        .map(|cut| cut.index(text.len() + 1))
        .filter(|&i| text.get(i..).is_some_and(allowed))
        .collect();
    at.sort_unstable();
    let mut chunks = Vec::new();
    let mut from = 0;
    for i in at {
        chunks.push(text.get(from..i).unwrap());
        from = i;
    }
    chunks.push(text.get(from..).unwrap());
    chunks
}

fn cuts() -> impl Strategy<Value = Vec<prop::sample::Index>> {
    prop::collection::vec(any::<prop::sample::Index>(), 0..20)
}

fn check_cursor(s: &Screen) -> Result<(), TestCaseError> {
    let c = s.cursor();
    // One past the last column is the phantom position after a full line.
    prop_assert!((0..=s.columns()).contains(&c.x), "{c:?}");
    prop_assert!((0..s.lines()).contains(&c.y), "{c:?}");
    Ok(())
}

/// Each row's cells account for exactly the screen's columns: a wide character
/// takes the cell after it along.
fn check_display(s: &mut Screen) -> Result<(), TestCaseError> {
    let display = s.display();
    prop_assert_eq!(i64::try_from(display.len()), Ok(s.lines()));
    for (y, row) in (0..).zip(&display) {
        let mut text = String::new();
        let mut x = 0;
        while x < s.columns() {
            let data = s.at(y, x).data;
            x += if data.is_empty() {
                1
            } else {
                cell_width(&data).max(1)
            };
            text.push_str(&data);
        }
        prop_assert_eq!(row, &text);
    }
    Ok(())
}

/// Counts, coordinates and modes at and past every limit.
fn extreme() -> impl Strategy<Value = i64> {
    prop_oneof![
        prop::sample::select(vec![i64::MIN, i64::MIN + 1, -9999, i64::MAX - 1, i64::MAX]),
        any::<i64>(),
        -3i64..50,
    ]
}

/// One public method, by number, with arbitrary arguments.
fn call(s: &mut Screen, method: u8, a: i64, b: i64, flag: bool) {
    match method {
        0 => s.cursor_up(a),
        1 => s.cursor_up1(a),
        2 => s.cursor_down(a),
        3 => s.cursor_down1(a),
        4 => s.cursor_back(a),
        5 => s.cursor_forward(a),
        6 => s.cursor_position(a, b),
        7 => s.cursor_to_column(a),
        8 => s.cursor_to_line(a),
        9 => s.insert_lines(a),
        10 => s.delete_lines(a),
        11 => s.insert_characters(a),
        12 => s.delete_characters(a),
        13 => s.erase_characters(a),
        14 => s.erase_in_line(a, flag),
        15 => s.erase_in_display(a),
        16 => s.set_margins(&[a, b]),
        17 => s.set_margins(&[a]),
        18 => s.set_mode(flag, &[a, b]),
        19 => s.reset_mode(flag, &[a, b]),
        20 => s.select_graphic_rendition(&[a, b]),
        21 => s.select_graphic_rendition(&[38, 5, a, 48, 2, a, b, a]),
        22 => s.clear_tab_stop(a),
        23 => s.report_device_status(a),
        24 => s.report_device_attributes(a, flag),
        25 => s.set_mode(true, &[6]),
        26 => s.set_mode(false, &[4]),
        27 => s.save_cursor(),
        28 => s.restore_cursor(),
        29 => s.index(),
        30 => s.reverse_index(),
        31 => s.set_tab_stop(),
        32 => s.tab(),
        33 => s.alignment_display(),
        34 => drop((
            s.at(a, b),
            s.buffer().at(a, b),
            s.buffer().stored_columns(a),
        )),
        35 => s.define_charset(if flag { "0" } else { "?" }, "("),
        _ => s.draw("a你\u{301}b"),
    }
}

proptest! {
    // A failure is turned into a unit test rather than a regressions file.
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn feeding_never_panics_and_stays_within_the_screen(
        size in (-2i64..40, -2i64..20),
        use_utf8: bool,
        text in output(false),
    ) {
        let mut s = drive(size, use_utf8, &[&text]);
        check_cursor(&s)?;
        check_display(&mut s)?;
    }

    /// Any split, over text that never cuts a draw short.
    #[test]
    fn chunk_boundaries_do_not_matter(
        size in (1i64..40, 1i64..20),
        use_utf8: bool,
        text in output(true),
        cuts in cuts(),
    ) {
        let chunks = split(&text, &cuts, |_| true);
        prop_assert_eq!(
            state(&mut drive(size, use_utf8, &chunks)),
            state(&mut drive(size, use_utf8, &[&text]))
        );
    }

    /// Arbitrary text. An unprintable character abandons the rest of its run
    /// of plain text, as in pyte, so a cut inside a run is observable there;
    /// one before a control character is not.
    #[test]
    fn chunk_boundaries_between_runs_do_not_matter(
        size in (1i64..40, 1i64..20),
        use_utf8: bool,
        text in output(false),
        cuts in cuts(),
    ) {
        let chunks = split(&text, &cuts, |rest| {
            rest.starts_with(['\0', '\x07', '\x08', '\t', '\n', '\r', '\x1b', '\x7f', '\u{9b}'])
        });
        prop_assert_eq!(
            state(&mut drive(size, use_utf8, &chunks)),
            state(&mut drive(size, use_utf8, &[&text]))
        );
    }

    /// With single-column text only, a displayed row has one character per
    /// column.
    #[test]
    fn narrow_rows_are_exactly_as_long_as_the_screen_is_wide(
        size in (1i64..40, 1i64..20),
        text in output(true),
    ) {
        let text = text.replace(|c: char| c > '~', "x");
        let mut s = drive(size, true, &[&text]);
        let columns = usize::try_from(s.columns()).unwrap();
        for row in s.display() {
            prop_assert_eq!(row.chars().count(), columns);
        }
    }

    #[test]
    fn any_dimension_is_clamped(columns in extreme(), lines in extreme()) {
        let s = Screen::new(columns, lines);
        prop_assert_eq!(s.columns(), columns.clamp(1, MAX_DIMENSION));
        prop_assert_eq!(s.lines(), lines.clamp(1, MAX_DIMENSION));
        check_cursor(&s)?;

        let mut s = Screen::new(10, 5);
        s.resize(lines, columns);
        let kept = |n: i64, old| if n == 0 { old } else { n.clamp(1, MAX_DIMENSION) };
        prop_assert_eq!(s.columns(), kept(columns, 10));
        prop_assert_eq!(s.lines(), kept(lines, 5));
    }

    /// Resizing between feeds. pyte leaves the cursor where it was when the
    /// screen shrinks (the `resize-shrink-lines` golden pins that), so it is
    /// bounded by the sizes seen, and by the current one once addressed.
    #[test]
    fn resizing_keeps_the_display_in_shape(
        steps in prop::collection::vec((output(false), -2i64..40, -2i64..20), 1..5),
    ) {
        let mut s = Screen::new(20, 6);
        let mut st = Stream::new();
        let (mut widest, mut tallest) = (132, 6);
        for (text, columns, lines) in steps {
            st.feed(&mut s, &text);
            let before = (s.columns(), s.lines());
            s.resize(lines, columns);
            widest = widest.max(s.columns());
            tallest = tallest.max(s.lines());
            prop_assert!((0..=widest).contains(&s.cursor().x));
            prop_assert!((0..tallest).contains(&s.cursor().y));
            // A resize to the current size is a noop.
            prop_assert!(s.margins().is_none() || before == (s.columns(), s.lines()));
            check_display(&mut s)?;
        }
        s.cursor_position(1, 1);
        check_cursor(&s)?;
    }

    #[test]
    fn no_method_panics_or_loses_the_cursor(
        size in (1i64..40, 1i64..20),
        calls in prop::collection::vec((0u8..37, extreme(), extreme(), any::<bool>()), 0..40),
    ) {
        let mut s = Screen::new(size.0, size.1);
        s.write_process_input = Some(Box::new(|reply| assert!(reply.starts_with('\x1b'))));
        for (method, a, b, flag) in calls {
            call(&mut s, method, a, b, flag);
            let c = s.cursor();
            prop_assert!(
                (0..=s.columns()).contains(&c.x) && (0..s.lines()).contains(&c.y),
                "method {} ({}, {}, {}) left {:?}", method, a, b, flag, c
            );
        }
        check_display(&mut s)?;
    }
}
