// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The pages and the cookies they set.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::{FromRequestParts as _, Request, State};
use axum::http::header::{CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use serde_json::Value;

use super::ui::{base_data, Shell, Ui};
use crate::server::routes_tunnels::ShareLink;
use crate::server::{ApiError, AppState, AuthPrincipal, SessionId};
use crate::serverauth::{extract_bearer_token, name_in_cookie, AuthRequest, ANONYMOUS};
use crate::serverconfig::UtermServerConfig;

/// Which page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Dashboard,
    Connect,
    Session,
    Operator,
    Replay,
    Inspect,
    SshKeys,
}

impl Page {
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Connect => "connect",
            Self::Session => "session",
            Self::Operator => "operator",
            Self::Replay => "replay",
            Self::Inspect => "inspect",
            Self::SshKeys => "ssh-keys",
        }
    }

    /// The side of the UI it belongs to.
    fn surface(self) -> &'static str {
        if self == Self::Session {
            "user"
        } else {
            "operator"
        }
    }

    pub(super) fn has_session(self) -> bool {
        !matches!(self, Self::Dashboard | Self::Connect | Self::SshKeys)
    }
}

/// Whether the browser reached the server over HTTPS. The header is any
/// client's to send, but only decides whether its own cookies are `Secure`.
fn is_secure(headers: &HeaderMap) -> bool {
    let proto = headers.get("x-forwarded-proto");
    let proto = proto.and_then(|proto| proto.to_str().ok());
    proto.is_some_and(|proto| proto.to_ascii_lowercase().contains("https"))
}

/// A cookie's value the way Python's `http.cookies` writes it: as it is if it
/// is a token, else in quotes with the bytes that are not allowed in octal.
fn cookie_value(value: &str) -> String {
    let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~:".contains(c);
    if !value.is_empty() && value.chars().all(token) {
        return value.to_owned();
    }
    let mut quoted = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            c if token(c) || " ()/<=>?@[]{}".contains(c) => quoted.push(c),
            c => {
                // Latin-1 is one byte, as the server reads it back.
                let code = u32::from(c);
                if code < 256 {
                    let _ = write!(quoted, "\\{code:03o}");
                } else {
                    for byte in c.to_string().bytes() {
                        let _ = write!(quoted, "\\{byte:03o}");
                    }
                }
            }
        }
    }
    quoted.push('"');
    quoted
}

/// The cookies of one answer.
struct Cookies(HeaderMap);

impl Cookies {
    fn set(&mut self, name: &str, value: &str, same_site: &str, secure: bool) {
        let secure = if secure { "; Secure" } else { "" };
        let value = cookie_value(value);
        let cookie = format!("{name}={value}; HttpOnly; Path=/; SameSite={same_site}{secure}");
        if let Ok(mut cookie) = HeaderValue::from_str(&cookie) {
            // The value may be a token.
            cookie.set_sensitive(true);
            self.0.append(SET_COOKIE, cookie);
        }
    }
}

/// The cookies that let the page's scripts and sockets act for its reader,
/// called `name`. `share` is the session a link led to, and the link's token.
pub(super) fn cookies(
    config: &UtermServerConfig,
    name: &str,
    page: Page,
    share: Option<(&str, &str)>,
    headers: &HeaderMap,
) -> HeaderMap {
    let auth = &config.auth;
    let secure = is_secure(headers);
    let request = AuthRequest::from_headers(headers, None);
    let mut cookies = Cookies(HeaderMap::new());
    let shown = name_in_cookie(name);
    cookies.set(&auth.principal_cookie, &shown, "lax", secure);
    cookies.set(&auth.surface_cookie, page.surface(), "lax", secure);
    if auth.mode == "jwt" && name != ANONYMOUS {
        if let Some(token) = extract_bearer_token(&request) {
            cookies.set(&auth.token_cookie, token, "lax", secure);
        }
    }
    if let Some((session_id, token)) = share {
        // The share token stays in a cookie scripts cannot read, never in the
        // page.
        let tunnel = &config.tunnel;
        let secure = secure && tunnel.cookie_secure;
        let name = format!("uterm_tunnel_{session_id}");
        let same_site = tunnel.cookie_samesite.as_str();
        cookies.set(&name, token, same_site, secure);
    }
    cookies.0
}

/// The page called `title`. `session` is the session it shows, and what the
/// link it was reached with is good for.
pub(super) fn html(
    page: Page,
    ui: &Ui,
    config: &UtermServerConfig,
    title: &str,
    session: Option<(&str, Option<&str>)>,
) -> String {
    let mut data = base_data(&config.ui, page.kind(), title);
    if let Some(data) = data.as_object_mut() {
        let mut add = |name: &str, value: Value| data.insert(name.to_owned(), value);
        if let Some((id, share_role)) = session {
            add("session_id", id.into());
            add("surface", page.surface().into());
            add("share_role", share_role.into());
        }
        // The first page leads to the one for SSH keys where they are of use.
        if page == Page::Dashboard && !config.auth.gateways.is_empty() {
            add("ssh_keys", true.into());
        }
    }
    let title = if page == Page::Replay {
        format!("{title} Replay")
    } else {
        title.to_owned()
    };
    ui.render(&Shell {
        title: &title,
        data,
        terminal: matches!(page, Page::Session | Page::Operator),
        // What runs in this page can open the server to somebody else for good.
        // It shows no terminal, and needs none of it.
        elsewhere: page != Page::SshKeys,
    })
}

pub(super) async fn page(
    page: Page,
    ui: Arc<Ui>,
    State(state): State<AppState>,
    principal: AuthPrincipal,
    request: Request,
) -> Result<Response, ApiError> {
    let (mut parts, _) = request.into_parts();
    let mut id = None;
    let mut title = state.config.server.title.clone();
    if page.has_session() {
        let SessionId(session_id) = SessionId::from_request_parts(&mut parts, &state).await?;
        let session = state.readable_session(&principal, &session_id).await?;
        title.clone_from(&session.display_name);
        id = Some(session_id);
    }
    let link = parts.extensions.get::<ShareLink>();
    let session = id.as_deref().map(|id| (id, link.map(|link| link.role)));
    let html = html(page, &ui, &state.config, &title, session);
    let mut response = (StatusCode::OK, html).into_response();
    let headers = response.headers_mut();
    headers.extend(cookies(
        &state.config,
        principal.name(),
        page,
        id.as_deref().zip(link.map(|link| link.token.as_str())),
        &parts.headers,
    ));
    let html = HeaderValue::from_static("text/html; charset=utf-8");
    headers.insert(CONTENT_TYPE, html);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cookie_value_reads_back_and_cannot_break_out() {
        assert_eq!(cookie_value("alice@example"), "\"alice@example\"");
        assert_eq!(cookie_value("a.b-c_d"), "a.b-c_d");
        for value in [
            "a;b\r\nSet-Cookie: x=1",
            "a\"b\\c, d",
            "\u{e9}",
            "",
            "\u{7f}\0",
        ] {
            let written = cookie_value(value);
            assert!(!written.contains([';', '\r', '\n', '\0', ',']), "{written}");
            let mut headers = HeaderMap::new();
            let header = HeaderValue::from_str(&format!("name={written}")).unwrap();
            headers.insert("cookie", header);
            let read = AuthRequest::from_headers(&headers, None);
            let read = read.cookie("name").unwrap_or_default().to_owned();
            assert_eq!(read, value);
        }
        assert_eq!(cookie_value("\u{20ac}"), "\"\\342\\202\\254\"");
    }
}
