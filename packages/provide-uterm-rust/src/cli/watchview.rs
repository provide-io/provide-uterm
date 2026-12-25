// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How `uterm watch` looks. Plain text: whatever a request or a server put in
//! it is shown, never acted on by the terminal.

use super::console::printable;
use super::watchmodel::{Content, Exchange, Layout, WatchModel};

/// Lines that are neither requests nor details: the title, the column names,
/// the line between and the status.
const FRAME_LINES: usize = 4;

/// A byte count as people read it.
pub(super) fn human_size(size: usize) -> String {
    const KIB: usize = 1024;
    // Shown with one decimal.
    #[allow(clippy::cast_precision_loss)]
    let value = size as f64;
    if size < KIB {
        format!("{size}B")
    } else if size < KIB * KIB {
        format!("{:.1}KB", value / 1024.0)
    } else {
        format!("{:.1}MB", value / (1024.0 * 1024.0))
    }
}

/// At most `width` characters of `text`, the last an ellipsis if some are
/// missing.
pub(super) fn truncate(text: &str, width: usize) -> String {
    if text.chars().nth(width).is_none() {
        return text.to_owned();
    }
    if width <= 1 {
        return text.chars().take(width).collect();
    }
    let mut out: String = text.chars().take(width - 1).collect();
    out.push('…');
    out
}

fn row(marker: &str, exchange: &Exchange) -> String {
    let (status, duration, size) = match &exchange.answer {
        None => ("...".to_owned(), "-".to_owned(), "-".to_owned()),
        Some(answer) => (
            answer.status.to_string(),
            format!("{:.0}ms", answer.duration_ms),
            human_size(answer.content.body_size),
        ),
    };
    let method = printable(&exchange.method);
    let url = truncate(&printable(&exchange.url), 40);
    format!("{marker}{method:<7} {url:<40} {status:<6} {duration:<8} {size:<8}")
}

fn content_lines(lines: &mut Vec<String>, kind: &str, content: &Content) {
    lines.extend([String::new(), format!("{kind} Headers")]);
    for (name, value) in &content.headers {
        lines.push(format!("  {}: {}", printable(name), printable(value)));
    }
    let body = content.body();
    if !body.is_empty() {
        lines.extend([String::new(), format!("{kind} Body")]);
        lines.extend(
            body.lines()
                .map(|line| printable(&line.replace('\t', "    "))),
        );
    }
}

/// The request and its answer in full.
pub(super) fn detail_lines(exchange: &Exchange) -> Vec<String> {
    let (method, url) = (printable(&exchange.method), printable(&exchange.url));
    let mut lines = vec![format!("{method} {url}")];
    if let Some(answer) = &exchange.answer {
        lines.push(format!(
            "{} {} — {:.0}ms",
            answer.status,
            printable(&answer.status_text),
            answer.duration_ms
        ));
    }
    content_lines(&mut lines, "Request", &exchange.request);
    if let Some(answer) = &exchange.answer {
        content_lines(&mut lines, "Response", &answer.content);
    }
    lines
}

fn status_bar(model: &WatchModel) -> String {
    let connection = match &model.connection {
        Ok(()) => "Connected".to_owned(),
        Err(reason) if reason.is_empty() => "Disconnected".to_owned(),
        Err(reason) => format!("Disconnected ({})", printable(reason)),
    };
    let filter = if model.filter.is_empty() {
        "ALL"
    } else {
        model.filter
    };
    format!(
        " {}  {connection}  {} requests  layout={}  filter={filter}  [l]ayout [f]ilter [q]uit",
        printable(&model.tunnel_id),
        model.requests,
        model.layout.name()
    )
}

/// The view as lines, none longer and no more of them than the terminal has
/// room for.
#[must_use]
pub fn render(model: &WatchModel) -> Vec<String> {
    let (cols, rows) = (usize::from(model.size.0), usize::from(model.size.1));
    let mut lines = lines(model, rows);
    lines.truncate(rows);
    lines.iter().map(|line| truncate(line, cols)).collect()
}

fn lines(model: &WatchModel, rows: usize) -> Vec<String> {
    if model.quitting {
        return Vec::new();
    }
    let selected = model.selected();
    let modal = model.layout == Layout::Modal;
    if let Some(exchange) = selected.filter(|_| modal && model.show_detail) {
        return detail_lines(exchange);
    }
    let detail = match selected {
        _ if modal => Vec::new(),
        Some(exchange) => detail_lines(exchange),
        None => vec!["(select a request)".to_owned()],
    };
    let mut out = vec![
        format!("uterm watch — {}", printable(&model.tunnel_id)),
        format!(
            "  {:<7} {:<40} {:<6} {:<8} {:<8}",
            "Method", "URL", "Status", "Dur", "Size"
        ),
    ];
    // Half the room is the table's, and whatever the details leave.
    let room = rows.saturating_sub(FRAME_LINES);
    let table = room.saturating_sub(detail.len()).max(room / 2).max(1);
    // The rows around the cursor, which is never out of sight.
    let first = (model.cursor + 1).saturating_sub(table);
    let before = out.len();
    out.extend(
        model
            .filtered()
            .enumerate()
            .skip(first)
            .take(table)
            .map(|(at, exchange)| row(if at == model.cursor { "> " } else { "  " }, exchange)),
    );
    if out.len() == before {
        out.push("  (no requests)".to_owned());
    }
    let left = room.saturating_sub(out.len() - before);
    out.push(String::new());
    out.extend(detail.into_iter().take(left));
    out.push(status_bar(model));
    out
}

#[cfg(test)]
#[path = "watchview_tests.rs"]
mod tests;
