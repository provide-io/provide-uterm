// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The frontend's files.

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::extract::{RawPathParams, State};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse as _, Response};
use tokio::io::AsyncReadExt as _;
use tokio_util::io::ReaderStream;

use crate::server::{ApiError, AppState};

/// Longest path below the mount, in bytes.
const MAX_PATH_BYTES: usize = 1024;

fn content_type(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|extension| extension.to_str());
    match extension.unwrap_or_default().to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/vnd.microsoft.icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// A decoded path below the mount as a relative one, if it names nothing but
/// plain directories and a file.
fn relative(path: &str) -> Option<PathBuf> {
    let odd = |c: char| matches!(c, '\\' | ':') || c.is_control();
    if path.is_empty() || path.len() > MAX_PATH_BYTES || path.contains(odd) {
        return None;
    }
    // `//` and `/./` would be dropped by `components`, so they are looked for
    // here: one file has one address.
    if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return None;
    }
    let path = Path::new(path);
    let plain = |part: Component<'_>| matches!(part, Component::Normal(_));
    path.components().all(plain).then(|| path.to_owned())
}

/// The file at `path` below `root`, links followed, unless they lead out.
async fn locate(root: &Path, path: &Path) -> Option<PathBuf> {
    let root = tokio::fs::canonicalize(root).await.ok()?;
    let file = tokio::fs::canonicalize(root.join(path)).await.ok()?;
    // Looked at before it is opened: opening a pipe would wait for a writer.
    let found = tokio::fs::symlink_metadata(&file).await.ok()?;
    (file.starts_with(&root) && found.is_file()).then_some(file)
}

/// The file at the decoded `path` below `root`, which `raw` asked for.
pub(super) async fn answer(
    root: &Path,
    raw: &str,
    path: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    // An encoded slash would make one path segment look like two.
    if raw.to_ascii_lowercase().contains("%2f") {
        return None;
    }
    let path = locate(root, &relative(path)?).await?;
    let file = tokio::fs::File::open(&path).await.ok()?;
    let found = file.metadata().await.ok()?;
    if !found.is_file() {
        return None;
    }
    let size = found.len();
    let changed = found.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let etag = format!("\"{:x}-{size:x}\"", changed.as_nanos());
    let known = headers
        .get(IF_NONE_MATCH)
        .and_then(|tags| tags.to_str().ok());
    let same = |tag: &str| {
        let tag = tag.trim();
        tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag
    };
    if known.is_some_and(|tags| tags.split(',').any(same)) {
        return Some((StatusCode::NOT_MODIFIED, [(ETAG, etag)]).into_response());
    }
    let headers = [
        (CONTENT_TYPE, content_type(&path).to_owned()),
        (CONTENT_LENGTH, size.to_string()),
        (ETAG, etag),
    ];
    // Never more than was announced, should the file grow meanwhile.
    let body = Body::from_stream(ReaderStream::new(file.take(size)));
    Some((headers, body).into_response())
}

/// Serves a file of the frontend to anyone.
pub(super) async fn serve(
    State(state): State<AppState>,
    uri: axum::http::Uri,
    params: RawPathParams,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let missing = || ApiError::not_found("Not Found");
    let root = state.frontend_dir.as_deref().ok_or_else(missing)?;
    let path = params
        .iter()
        .find_map(|(name, path)| (name == "path").then_some(path));
    let path = path.ok_or_else(missing)?;
    answer(root, uri.path(), path, &headers)
        .await
        .ok_or_else(missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_relative_paths() {
        for path in ["a.js", "assets/main-1.js", ".vite/manifest.json", "a b/..c"] {
            assert_eq!(relative(path), Some(PathBuf::from(path)), "{path}");
        }
        let long = "a".repeat(MAX_PATH_BYTES + 1);
        for path in [
            "",
            "/",
            "/etc/passwd",
            "..",
            "../x",
            "a/../b",
            "a/./b",
            "a//b",
            "a/",
            "a\\b",
            "c:x",
            "a\0b",
            "a\nb",
            &long,
        ] {
            assert_eq!(relative(path), None, "{path:?}");
        }
    }
}
