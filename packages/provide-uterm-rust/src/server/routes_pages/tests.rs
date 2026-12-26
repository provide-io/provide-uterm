// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The shared corpus of the pages and of the cookies they set.

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};

use super::pages::{cookies, html, Page};
use super::terminal;
use super::ui::Ui;
use crate::serverconfig::{ConfigValue, GatewayConfig, TunnelConfig, UiConfig, UtermServerConfig};

const PAGES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/pages_golden.json"
));
const PAGE_KINDS: [Page; 7] = [
    Page::Dashboard,
    Page::Connect,
    Page::Session,
    Page::Operator,
    Page::Replay,
    Page::Inspect,
    Page::SshKeys,
];

fn rows<'a>(corpus: &'a Value, section: &str, count: usize) -> &'a [Value] {
    let rows = corpus[section].as_array().unwrap();
    assert_eq!(rows.len(), count, "{section}");
    rows
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap()
}

fn kind(row: &Value) -> Page {
    let named = |page: &&Page| page.kind() == text(row, "kind");
    *PAGE_KINDS.iter().find(named).unwrap()
}

fn ui(row: &Value) -> UiConfig {
    UiConfig::from_value(&ConfigValue::from(&row["ui"])).unwrap()
}

#[test]
fn the_pages_are_the_references() {
    let corpus: Value = serde_json::from_str(PAGES).unwrap();
    for row in rows(&corpus, "pages", 92) {
        let mut config = UtermServerConfig {
            ui: ui(row),
            ..UtermServerConfig::default()
        };
        if row["gateway"] == true {
            config.auth.gateways = vec![GatewayConfig {
                id: "gate".to_owned(),
                public_key: String::new(),
                allow_admin: false,
            }];
        }
        let given = |key: &str| Some(&row[key]).filter(|manifest| !manifest.is_null());
        let ui = Ui::new(&config.ui, given("vite"), given("vanilla"));
        let page = kind(row);
        let session = page.has_session().then_some(("s-1", None));
        let html = html(page, &ui, &config, text(row, "title"), session);
        assert_eq!(html, text(row, "html"), "{row}");
    }
}

#[test]
fn a_page_sets_the_cookies_of_the_reference() {
    let corpus: Value = serde_json::from_str(PAGES).unwrap();
    for row in rows(&corpus, "cookies", 18) {
        let mut config = UtermServerConfig::default();
        text(row, "mode").clone_into(&mut config.auth.mode);
        let tunnel = json!({
            "cookie_secure": row["secure"],
            "cookie_samesite": row["same_site"],
        });
        config.tunnel = TunnelConfig::from_value(&ConfigValue::from(&tunnel)).unwrap();
        let headers = row["headers"].as_object().unwrap().iter();
        let headers: HeaderMap = headers
            .map(|(name, value)| {
                let name = HeaderName::try_from(name).unwrap();
                (
                    name,
                    HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
                )
            })
            .collect();
        let page = kind(row);
        let share = row["share"].as_str().filter(|_| page.has_session());
        let share = share.map(|token| ("s-1", token));
        let set = cookies(&config, text(row, "name"), page, share, &headers);
        let set: Vec<_> = set.values().map(|value| value.to_str().unwrap()).collect();
        assert_eq!(json!(set), row["set"], "{row}");
    }
}

#[test]
fn the_page_of_a_bare_terminal_is_the_references() {
    let corpus: Value = serde_json::from_str(PAGES).unwrap();
    for row in rows(&corpus, "terminal", 11) {
        let [title, assets, path] = ["title", "assets", "path"].map(|key| text(row, key));
        let page = terminal::page(&row["vanilla"], title, assets, path, &ui(row));
        assert_eq!(json!(page), row["html"], "{row}");
    }
}
