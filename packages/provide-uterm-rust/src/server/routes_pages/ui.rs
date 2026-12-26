// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The HTML of the pages. Each is a shell that loads the frontend and hands it
//! its data as JSON.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::pycompat::{dumps, str_value, truthy, DumpsOptions};
use crate::serverconfig::UiConfig;

/// Largest build manifest read.
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
/// The React application's entry in its manifest.
const REACT_ENTRY: &str = "src/main.tsx";
/// The entry of the plain page's script.
const HIJACK_ENTRY: &str = "src/hijack.ts";
/// Where the manifest of the plain scripts is: the one without a leading dot
/// survives packaging.
pub(super) const PLAIN_MANIFESTS: [&str; 2] =
    [".vite/vanilla-manifest.json", "vanilla-manifest.json"];
const NOSCRIPT: &str = "<noscript><div class='page'><div class='card'>\
                        This application requires JavaScript.</div></div></noscript>";

/// Python's `html.escape`.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            c => out.push(c),
        }
    }
    out
}

/// The first of `names` below `dir` that is there, as JSON. One that cannot be
/// read is as good as none: the page falls back to the plain scripts.
pub(super) fn manifest(dir: &Path, names: &[&str]) -> Option<Value> {
    let path = names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())?;
    let read = || -> Result<Value, String> {
        let file = File::open(&path).map_err(|error| error.to_string())?;
        let mut text = String::new();
        let mut file = file.take(MAX_MANIFEST_BYTES);
        file.read_to_string(&mut text)
            .map_err(|error| error.to_string())?;
        serde_json::from_str(&text).map_err(|error| error.to_string())
    };
    read()
        .inspect_err(|error| {
            crate::server::log_warn(&format!("frontend_manifest_unreadable error={error}"));
        })
        .ok()
}

/// The tags that load the styles of an entry of a manifest.
pub(super) fn style_tags(entry: &Map<String, Value>, assets: &str) -> String {
    let mut tags = String::new();
    let styles = entry.get("css").and_then(Value::as_array);
    for style in styles.map_or(&[][..], Vec::as_slice) {
        let style = escape(&str_value(style));
        tags.extend(["<link rel='stylesheet' href='", assets, "/", &style, "'>"]);
    }
    tags
}

/// The tags that load the React application, or nothing without one.
fn react_tags(manifest: Option<&Value>, assets: &str) -> String {
    let entry = manifest.and_then(|manifest| manifest.get(REACT_ENTRY)?.as_object());
    let Some(entry) = entry else {
        return String::new();
    };
    let mut tags = style_tags(entry, assets);
    if let Some(script) = entry.get("file").filter(|file| truthy(file)) {
        tags += &script_tag(assets, &str_value(script));
    }
    tags
}

pub(super) fn script_tag(assets: &str, name: &str) -> String {
    let name = escape(name);
    format!("<script type='module' src='{assets}/{name}'></script>")
}

/// What the pages load from elsewhere: xterm.js, its add-on and the font.
pub(super) fn cdn_tags(ui: &UiConfig) -> String {
    let script = |base: &str, file: &str, integrity: &str| {
        if base.is_empty() {
            return String::new();
        }
        // With a hash, the browser does not run a script that was tampered
        // with; the page's cookies and share tokens depend on it.
        let integrity = if integrity.is_empty() {
            String::new()
        } else {
            let integrity = escape(integrity);
            format!(" integrity='{integrity}' crossorigin='anonymous'")
        };
        let base = escape(base);
        format!("<script src='{base}/lib/{file}'{integrity}></script>")
    };
    let mut tags = String::new();
    if !ui.xterm_cdn.is_empty() {
        let base = escape(&ui.xterm_cdn);
        tags.extend(["<link rel='stylesheet' href='", &base, "/css/xterm.css'>"]);
    }
    if !ui.fonts_cdn.is_empty() {
        let fonts = escape(&ui.fonts_cdn);
        tags.extend(["<link href='", &fonts, "' rel='stylesheet'>"]);
    }
    tags += &script(&ui.xterm_cdn, "xterm.js", &ui.xterm_cdn_integrity);
    let fitaddon = &ui.fitaddon_cdn_integrity;
    tags + &script(&ui.fitaddon_cdn, "addon-fit.js", fitaddon)
}

/// The page's data. Its JSON has a `<` in strings only, where the escape means
/// the same, and without one it cannot end the element or nest another.
fn bootstrap_tag(data: &Value) -> String {
    let data = dumps(data, &DumpsOptions::PYTHON_DEFAULT).replace('<', "\\u003c");
    format!("<script type='application/json' id='app-bootstrap'>{data}</script>")
}

/// What does not change from page to page. The manifests are read once, when
/// the server is built.
#[derive(Debug)]
pub(super) struct Ui {
    /// Whether the React application is there.
    react: bool,
    react_tags: String,
    hijack_tag: String,
    cdn_tags: String,
}

/// One page.
pub(super) struct Shell<'a> {
    pub(super) title: &'a str,
    pub(super) data: Value,
    /// Whether the plain script renders a session when React is not there.
    pub(super) terminal: bool,
    /// Whether it may load anything from another host.
    pub(super) elsewhere: bool,
}

impl Ui {
    pub(super) fn load(config: &UiConfig, frontend: Option<&Path>) -> Self {
        // The one without a leading dot survives packaging.
        let react = ["vite-manifest.json", ".vite/manifest.json"];
        let read = |names: &[&str]| frontend.and_then(|dir| manifest(dir, names));
        Self::new(
            config,
            read(&react).as_ref(),
            read(&PLAIN_MANIFESTS).as_ref(),
        )
    }

    /// For the manifests of the React application and of the plain scripts.
    pub(super) fn new(config: &UiConfig, react: Option<&Value>, plain: Option<&Value>) -> Self {
        let assets = escape(&config.assets_path);
        let react_tags = react_tags(react, &assets);
        let hijack =
            plain.and_then(|manifest| Some(str_value(manifest.get(HIJACK_ENTRY)?.get("file")?)));
        let hijack = hijack.unwrap_or_else(|| "hijack.js".to_owned());
        Self {
            react: !react_tags.is_empty(),
            react_tags,
            hijack_tag: script_tag(&assets, &hijack),
            cdn_tags: cdn_tags(config),
        }
    }

    pub(super) fn render(&self, page: &Shell<'_>) -> String {
        // The React application registers the plain script's elements itself;
        // loading both would define them twice and break the page.
        let plain = page.terminal && !self.react;
        let (root, script) = if plain {
            (
                "<uterm-session id='app-root'></uterm-session>",
                self.hijack_tag.as_str(),
            )
        } else {
            ("<div id='app-root'></div>", "")
        };
        format!(
            "<!DOCTYPE html><html><head><meta charset='UTF-8'>\
             <meta name='viewport' content='width=device-width, initial-scale=1.0'>\
             <title>{}</title>{}{script}{}<body>{root}{NOSCRIPT}{}</body></html>",
            escape(page.title),
            if page.elsewhere { &self.cdn_tags } else { "" },
            self.react_tags,
            bootstrap_tag(&page.data),
        )
    }
}

/// The data every page has.
pub(super) fn base_data(ui: &UiConfig, kind: &str, title: &str) -> Value {
    json!({
        "page_kind": kind,
        "title": title,
        "app_path": crate::serverconfig::mount_prefix(&ui.app_path),
        "assets_path": ui.assets_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_as_python_does() {
        let escaped = "&lt;a href=&quot;x&quot;&gt;&#x27;&amp;";
        assert_eq!(escape("<a href=\"x\">'&"), escaped);
    }

    #[test]
    fn data_stays_inside_its_element() {
        let title = "</script><!--<script>";
        let tag = bootstrap_tag(&json!({"title": title}));
        let data = tag
            .strip_prefix("<script type='application/json' id='app-bootstrap'>")
            .and_then(|tag| tag.strip_suffix("</script>"))
            .unwrap();
        assert!(!data.contains('<'), "{data}");
        let read: Value = serde_json::from_str(data).unwrap();
        assert_eq!(read["title"], title);
    }

    #[test]
    fn the_element_is_the_references() {
        let corpus: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/security_output_golden.json"
        )))
        .unwrap();
        let cases = corpus["page_bootstrap"].as_array().unwrap();
        assert_eq!(cases.len(), 5);
        for case in cases {
            let tag = bootstrap_tag(&json!({"title": case["title"]}));
            assert_eq!(case["element"], tag);
        }
    }

    #[test]
    fn a_malformed_entry_loads_nothing() {
        for manifest in [
            json!({}),
            json!([]),
            json!({REACT_ENTRY: "text"}),
            json!({REACT_ENTRY: {"css": "text"}}),
            json!({REACT_ENTRY: {"file": ""}}),
        ] {
            assert_eq!(react_tags(Some(&manifest), "/a"), "", "{manifest}");
        }
        let entry = json!({REACT_ENTRY: {"file": "m'.js", "css": ["a.css", "b.css"]}});
        assert_eq!(
            react_tags(Some(&entry), "/a"),
            "<link rel='stylesheet' href='/a/a.css'><link rel='stylesheet' href='/a/b.css'>\
             <script type='module' src='/a/m&#x27;.js'></script>"
        );
    }
}
