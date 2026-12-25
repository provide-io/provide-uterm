// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The pages and the cookies they set.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::{FromRequestParts as _, Request, State};
use axum::http::header::{CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use serde_json::{Map, Value};

use super::ui::{base_data, Shell, Ui};
use crate::server::{ApiError, AppState, AuthPrincipal, SessionId};
use crate::serverauth::{extract_bearer_token, AuthRequest, Principal, ANONYMOUS};

/// Which page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Dashboard,
    Connect,
    Session,
    Operator,
    Replay,
    Inspect,
}

impl Page {
    fn kind(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Connect => "connect",
            Self::Session => "session",
            Self::Operator => "operator",
            Self::Replay => "replay",
            Self::Inspect => "inspect",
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

    fn has_session(self) -> bool {
        !matches!(self, Self::Dashboard | Self::Connect)
    }
}

/// The role a tunnel share gives its holder, whose subject is
/// `share:{tunnel}:{role}`.
fn share_role(principal: &Principal) -> Option<&str> {
    let subject = principal.subject_id.strip_prefix("share:")?;
    let (_, role) = subject.rsplit_once(':')?;
    principal.tunnel_share.then_some(role)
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
    if value.chars().all(token) {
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

/// The cookies that let the page's scripts and sockets act for its reader.
fn cookies(
    state: &AppState,
    principal: &Principal,
    page: Page,
    session_id: Option<&str>,
    headers: &HeaderMap,
) -> HeaderMap {
    let auth = &state.config.auth;
    let secure = is_secure(headers);
    let request = AuthRequest::from_headers(headers, None);
    let mut cookies = Cookies(HeaderMap::new());
    let name = principal.name();
    cookies.set(&auth.principal_cookie, name, "lax", secure);
    cookies.set(&auth.surface_cookie, page.surface(), "lax", secure);
    if auth.mode == "jwt" && name != ANONYMOUS {
        if let Some(token) = extract_bearer_token(&request) {
            cookies.set(&auth.token_cookie, token, "lax", secure);
        }
    }
    if let Some(session_id) = session_id.filter(|_| principal.tunnel_share) {
        // The share token stays in a cookie scripts cannot read, never in the
        // page.
        let name = format!("uterm_tunnel_{session_id}");
        if let Some(token) = request.cookie(&name) {
            let tunnel = &state.config.tunnel;
            let secure = secure && tunnel.cookie_secure;
            cookies.set(&name, token, tunnel.cookie_samesite.as_str(), secure);
        }
    }
    cookies.0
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
    let mut data = base_data(&state.config, page.kind(), &title);
    if let (Some(id), Some(data)) = (&id, data.as_object_mut()) {
        let fields: [(&str, Value); 3] = [
            ("session_id", id.as_str().into()),
            ("surface", page.surface().into()),
            ("share_role", share_role(&principal).into()),
        ];
        data.extend(Map::from_iter(
            fields.map(|(name, value)| (name.to_owned(), value)),
        ));
    }
    if page == Page::Replay {
        title.push_str(" Replay");
    }
    let html = ui.render(&Shell {
        title: &title,
        data,
        terminal: matches!(page, Page::Session | Page::Operator),
    });
    let mut response = (StatusCode::OK, html).into_response();
    let headers = response.headers_mut();
    headers.extend(cookies(
        &state,
        &principal,
        page,
        id.as_deref(),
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

    #[test]
    fn only_a_tunnel_share_has_a_share_role() {
        let mut principal = Principal::new("share:t:operator", []);
        assert_eq!(share_role(&principal), None);
        principal.tunnel_share = true;
        assert_eq!(share_role(&principal), Some("operator"));
        "alice".clone_into(&mut principal.subject_id);
        assert_eq!(share_role(&principal), None);
    }
}
