// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The bare terminal: one page at `/` and the frontend it loads below
//! `/static`, for a host that has a socket and no server around it. The
//! reference's is in `cli/__init__.py`, `_cmd_proxy`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::RawPathParams;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{Html, IntoResponse as _};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use super::assets;
use super::ui::{cdn_tags, escape, manifest, script_tag, style_tags, PLAIN_MANIFESTS};
use crate::pycompat::{dumps, str_value, DumpsOptions};
use crate::serverconfig::UiConfig;

/// Where the frontend's files are.
const ASSETS: &str = "/static";
/// The page of the build whose styles this one has.
const PAGE_ENTRY: &str = "terminal.html";
/// The script that defines the element.
const SCRIPT_ENTRY: &str = "src/terminal.ts";

/// The page of a terminal called `title` on the socket at `ws_path`, whose
/// frontend is `build`, below `assets`.
pub(super) fn page(
    build: &Value,
    title: &str,
    assets: &str,
    ws_path: &str,
    ui: &UiConfig,
) -> Option<String> {
    let assets = escape(assets);
    let script = str_value(build.get(SCRIPT_ENTRY)?.get("file")?);
    let styles = build.get(PAGE_ENTRY).and_then(Value::as_object);
    let config = json!({"wsUrl": ws_path, "title": title});
    // A `<` is in a string only, where the escape means the same, and without
    // one the text cannot end the element it is in.
    let config = dumps(&config, &DumpsOptions::PYTHON_DEFAULT).replace('<', "\\u003c");
    Some(format!(
        "<!DOCTYPE html><html lang='en'><head><meta charset='UTF-8'>\
         <meta name='viewport' content='width=device-width, initial-scale=1.0, maximum-scale=1.0'>\
         <title>{}</title>{}{}{}</head><body><div id='app'></div><script type='module'>\
         await customElements.whenDefined('uterm-terminal');\
         const terminal = document.createElement('uterm-terminal');\
         terminal.config = {config};\
         document.getElementById('app').appendChild(terminal);\
         window.demoTerminal = terminal;\
         terminal.connect();\
         </script></body></html>",
        escape(title),
        styles.map_or_else(String::new, |entry| style_tags(entry, &assets)),
        cdn_tags(ui),
        script_tag(&assets, &script),
    ))
}

/// The routes of a terminal called `title` on the socket at `ws_path`, or
/// nothing when `frontend` does not hold a build of it.
pub(crate) fn terminal_page(frontend: PathBuf, title: &str, ws_path: &str) -> Option<Router> {
    let build = manifest(&frontend, &PLAIN_MANIFESTS)?;
    let page = page(&build, title, ASSETS, ws_path, &UiConfig::default())?;
    let page = Html(page);
    let root: Arc<Path> = frontend.into();
    let file = move |uri: Uri, params: RawPathParams, headers: HeaderMap| {
        let root = Arc::clone(&root);
        async move {
            let path = params.iter().next().map_or("", |(_, path)| path);
            let answer = assets::answer(&root, uri.path(), path, &headers).await;
            answer.unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
        }
    };
    let routes = Router::new().route("/", get(move || std::future::ready(page.clone())));
    Some(routes.route(&format!("{ASSETS}/{{*path}}"), get(file)))
}
