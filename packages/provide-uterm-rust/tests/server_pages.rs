// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The pages, their cookies and the frontend's files. Go: `ui_test.go`.

#![cfg(test)]

mod server_support;

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use provide_uterm::server::ServerBuilder;
use provide_uterm::serverauth::{AuthError, AuthRequest, IdentityProvider, Principal, Role};
use provide_uterm::serverconfig::{CookieSameSite, UtermServerConfig};
use serde_json::{json, Value};
use server_support::{config, session, token, Reply, TestServer};
use tempfile::TempDir;

/// The four pages about one session.
const SESSION_PAGES: [&str; 4] = ["session", "operator", "replay", "inspect"];

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A frontend directory with these files.
fn frontend(files: &[(&str, &str)]) -> TempDir {
    let root = TempDir::new().unwrap();
    for (name, text) in files {
        write(root.path(), name, text);
    }
    root
}

async fn start(config: UtermServerConfig, frontend: Option<&TempDir>) -> TestServer {
    let directory = frontend.map(|root| root.path().to_owned());
    let server = TestServer::start_with(config, |builder| match directory {
        Some(directory) => builder.frontend_dir(directory),
        None => builder,
    });
    let server = server.await;
    let mut definition = session("s1", None, "public");
    definition.display_name = "My Box".to_owned();
    server.registry.insert(definition);
    server
}

const REACT: (&str, &str) = (
    "vite-manifest.json",
    r#"{"src/main.tsx": {"file": "assets/main-A.js", "css": ["assets/main-B.css"]}}"#,
);

const BOOTSTRAP: &str = "<script type='application/json' id='app-bootstrap'>";

fn bootstrap(page: &str) -> Value {
    let (_, data) = page.split_once(BOOTSTRAP).unwrap();
    let (data, _) = data.split_once("</script>").unwrap();
    serde_json::from_str(data).unwrap()
}

/// The value and the attributes of a cookie the answer sets.
fn cookie(reply: &Reply, name: &str) -> Option<(String, String)> {
    let cookies = reply.headers.iter().filter(|(key, _)| key == "set-cookie");
    let mut cookies = cookies.filter_map(|(_, cookie)| cookie.split_once('='));
    let (_, cookie) = cookies.find(|(key, _)| *key == name)?;
    let (value, attributes) = cookie.split_once("; ")?;
    Some((value.to_owned(), attributes.to_owned()))
}

/// The page as the reference writes it, to the byte.
#[tokio::test]
async fn a_page_is_the_references() {
    let root = frontend(&[REACT]);
    let mut config = config();
    config.ui.xterm_cdn_integrity = "sha384-X".to_owned();
    let ui = config.ui.clone();
    let server = start(config, Some(&root)).await;
    let reply = server.get("/app/replay/s1", &server.tokens.admin).await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert!(reply.header("content-security-policy").is_some());
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    let expected = [
        "<!DOCTYPE html><html><head><meta charset='UTF-8'>",
        "<meta name='viewport' content='width=device-width, initial-scale=1.0'>",
        "<title>My Box Replay</title>",
        &format!(
            "<link rel='stylesheet' href='{}/css/xterm.css'>",
            ui.xterm_cdn
        ),
        &format!(
            "<link href='{}' rel='stylesheet'>",
            ui.fonts_cdn.replace('&', "&amp;")
        ),
        &format!(
            "<script src='{}/lib/xterm.js' integrity='sha384-X' crossorigin='anonymous'></script>",
            ui.xterm_cdn,
        ),
        // Without a hash there is none to check.
        &format!(
            "<script src='{}/lib/addon-fit.js'></script>",
            ui.fitaddon_cdn
        ),
        "<link rel='stylesheet' href='/_terminal/assets/main-B.css'>",
        "<script type='module' src='/_terminal/assets/main-A.js'></script>",
        "<body><div id='app-root'></div><noscript><div class='page'><div class='card'>",
        "This application requires JavaScript.</div></div></noscript>",
        BOOTSTRAP,
        r#"{"page_kind": "replay", "title": "My Box", "app_path": "/app", "#,
        r#""assets_path": "/_terminal", "session_id": "s1", "surface": "operator", "#,
        r#""share_role": null}"#,
        "</script></body></html>",
    ];
    assert_eq!(reply.body, expected.concat());
    server.stop().await;
}

#[tokio::test]
async fn each_page_says_what_it_is() {
    let root = frontend(&[REACT]);
    let server = start(config(), Some(&root)).await;
    for (path, kind, surface) in [
        ("/app/", "dashboard", None),
        ("/app/connect", "connect", None),
        ("/app/session/s1", "session", Some("user")),
        ("/app/operator/s1", "operator", Some("operator")),
        ("/app/replay/s1", "replay", Some("operator")),
        ("/app/inspect/s1", "inspect", Some("operator")),
    ] {
        let reply = server.get(path, &server.tokens.viewer).await;
        let data = bootstrap(&reply.body);
        assert_eq!(data["page_kind"], kind);
        assert_eq!(
            (data["app_path"].clone(), data["assets_path"].clone()),
            (json!("/app"), json!("/_terminal"))
        );
        if surface.is_some() {
            assert_eq!(
                (data["surface"].as_str(), data["session_id"].as_str()),
                (surface, Some("s1"))
            );
            assert_eq!(data["share_role"], Value::Null);
        } else {
            assert_eq!(data["title"], UtermServerConfig::default().server.title);
            assert!(data.get("session_id").is_none());
        }
        let principal = cookie(&reply, "uterm_principal").unwrap();
        assert_eq!(
            principal,
            (
                "view1".to_owned(),
                "HttpOnly; Path=/; SameSite=lax".to_owned()
            )
        );
        let (value, _) = cookie(&reply, "uterm_surface").unwrap();
        assert_eq!(value, surface.unwrap_or("operator"));
        // Its scripts are the application's, which brings the plain page's.
        assert!(!reply.body.contains("hijack.js"));
    }
    server.stop().await;
}

/// Without the application's manifest the plain script renders the session.
#[tokio::test]
async fn the_plain_page_stands_in_for_the_application() {
    let hijack = r#"{"src/hijack.ts": {"file": "assets/hijack-X.js"}}"#;
    let huge = " ".repeat(9_000_000);
    for (files, script) in [
        (
            vec![("vanilla-manifest.json", hijack)],
            "assets/hijack-X.js",
        ),
        (
            vec![(".vite/vanilla-manifest.json", hijack)],
            "assets/hijack-X.js",
        ),
        (vec![], "hijack.js"),
        // Manifests that do not hold what they should.
        (vec![("vite-manifest.json", "{not json")], "hijack.js"),
        (
            vec![(".vite/manifest.json", r#"{"src/main.tsx": "nope"}"#)],
            "hijack.js",
        ),
        (vec![("vanilla-manifest.json", "[]")], "hijack.js"),
        (vec![("vite-manifest.json", huge.as_str())], "hijack.js"),
    ] {
        let root = frontend(&files);
        let server = start(config(), Some(&root)).await;
        let element = "<uterm-session id='app-root'></uterm-session>";
        let script = format!("<script type='module' src='/_terminal/{script}'></script>");
        for page in ["session", "operator"] {
            let path = format!("/app/{page}/s1");
            let reply = server.get(&path, &server.tokens.admin).await;
            assert!(
                reply.body.contains(element) && reply.body.contains(&script),
                "{}",
                reply.body
            );
        }
        for path in ["/app/", "/app/replay/s1"] {
            let reply = server.get(path, &server.tokens.admin).await;
            assert!(!reply.body.contains(element) && !reply.body.contains(&script));
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn a_name_cannot_break_out_of_the_page() {
    let server = start(config(), None).await;
    let evil = "</title></script><!--<script>alert(1)</script>\u{2028}'\"&";
    let mut definition = session("s1", None, "public");
    definition.display_name = evil.to_owned();
    server.registry.insert(definition);
    for page in SESSION_PAGES {
        let path = format!("/app/{page}/s1");
        let reply = server.get(&path, &server.tokens.admin).await;
        assert!(!reply.body.contains("<script>alert"), "{}", reply.body);
        assert!(!reply.body.contains("<!--"));
        assert_eq!(bootstrap(&reply.body)["title"], evil);
        assert_eq!(reply.body.matches("</title>").count(), 1);
        assert!(reply.body.contains("&lt;/title&gt;&lt;/script&gt;"));
    }
    server.stop().await;
}

#[tokio::test]
async fn a_page_needs_a_caller_who_may_read_the_session() {
    let server = start(config(), None).await;
    server.add_session("priv", Some("alice"), "private");
    for page in SESSION_PAGES {
        for (id, token, status) in [
            ("priv", server.tokens.viewer.as_str(), 403),
            ("priv", &server.tokens.operator, 403),
            ("ghost", &server.tokens.admin, 404),
            ("bad%20id", &server.tokens.admin, 422),
            ("a%2Fb", &server.tokens.admin, 422),
            ("s1", "", 401),
        ] {
            let reply = server.get(&format!("/app/{page}/{id}"), token).await;
            assert_eq!(reply.status, status, "{page} {id}");
            // A refusal hands out no cookies.
            assert!(reply.header("set-cookie").is_none());
        }
    }
    server.stop().await;
}

#[tokio::test]
async fn the_token_cookie_holds_the_callers_token_and_nothing_else_does() {
    let server = start(config(), None).await;
    let token = &server.tokens.admin;
    let bearer = format!("Bearer {token}");
    for (proto, secure) in [
        (None, false),
        (Some("http"), false),
        (Some("https"), true),
        (Some("HTTPS, http"), true),
    ] {
        let mut headers = vec![("Authorization", bearer.as_str())];
        headers.extend(proto.map(|proto| ("X-Forwarded-Proto", proto)));
        let reply = server.raw("GET", "/app/", &headers, "").await;
        let (value, attributes) = cookie(&reply, "uterm_token").unwrap();
        assert_eq!(&value, token);
        assert_eq!(attributes.ends_with("; Secure"), secure, "{attributes}");
        assert!(attributes.starts_with("HttpOnly; Path=/; SameSite=lax"));
        // Scripts cannot read it out of the page either.
        assert!(!reply.body.contains(token.as_str()));
    }
    // A page opened with the cookie alone has no bearer token to put in one.
    let held = format!("uterm_token={token}");
    let reply = server.raw("GET", "/app/", &[("Cookie", &held)], "").await;
    assert_eq!((reply.status, cookie(&reply, "uterm_token")), (200, None));
    server.stop().await;
}

/// Someone who came through a tunnel's link, as the `routes_tunnels` group
/// resolves them.
struct Shared;

#[async_trait]
impl IdentityProvider for Shared {
    async fn authenticate(&self, _: &AuthRequest) -> Result<Option<Principal>, AuthError> {
        let mut shared = Principal::new("share:s1:operator", [Role::Operator]);
        shared.tunnel_share = true;
        Ok(Some(shared))
    }
}

/// The link's token stays in its cookie, where scripts cannot read it.
#[tokio::test]
async fn a_tunnel_link_keeps_its_cookie() {
    let mut config = config();
    config.tunnel.cookie_samesite = CookieSameSite::Strict;
    config.tunnel.cookie_secure = false;
    let build = |builder: ServerBuilder| builder.identity(Arc::new(Shared));
    let server = TestServer::start_with(config, build).await;
    server.add_session("s1", None, "public");
    let headers = [
        (
            "Cookie",
            "uterm_tunnel_s1=link-token; uterm_tunnel_s2=other",
        ),
        ("X-Forwarded-Proto", "https"),
    ];
    let reply = server.raw("GET", "/app/operator/s1", &headers, "").await;
    assert_eq!(bootstrap(&reply.body)["share_role"], "operator");
    let expected = ("link-token", "HttpOnly; Path=/; SameSite=strict");
    let (value, attributes) = cookie(&reply, "uterm_tunnel_s1").unwrap();
    assert_eq!((value.as_str(), attributes.as_str()), expected);
    assert!(cookie(&reply, "uterm_tunnel_s2").is_none());
    assert!(!reply.body.contains("link-token"));
    // Nor is there anything to keep where there was none.
    let reply = server.get("/app/operator/s1", "").await;
    assert!(cookie(&reply, "uterm_tunnel_s1").is_none());
    server.stop().await;
}

/// A subject is any text a token may hold.
#[tokio::test]
async fn a_subject_cannot_add_to_its_cookie() {
    let server = start(config(), None).await;
    let subject = "a b;c\r\nSet-Cookie: x=1";
    let reply = server
        .get("/app/", &token(subject, "viewer", json!({})))
        .await;
    let (value, _) = cookie(&reply, "uterm_principal").unwrap();
    assert_eq!(value, "\"a b\\073c\\015\\012Set-Cookie: x=1\"");
    assert!(cookie(&reply, "x").is_none());
    server.stop().await;
}

#[tokio::test]
async fn pages_and_files_follow_the_configured_paths() {
    let root = frontend(&[("x.js", "//x")]);
    let mut config = config();
    config.ui.app_path = "/my/ui".to_owned();
    config.ui.assets_path = "/files".to_owned();
    config.ui.xterm_cdn = String::new();
    config.ui.fitaddon_cdn = String::new();
    config.ui.fonts_cdn = String::new();
    let server = start(config, Some(&root)).await;
    let reply = server.get("/my/ui/session/s1", &server.tokens.admin).await;
    assert_eq!(bootstrap(&reply.body)["app_path"], "/my/ui");
    assert!(reply.body.contains("src='/files/hijack.js'"));
    // Nothing is loaded from elsewhere.
    for elsewhere in ["xterm", "addon-fit", "https://"] {
        assert!(!reply.body.contains(elsewhere), "{}", reply.body);
    }
    assert_eq!(server.get("/files/x.js", "").await.body, "//x");
    assert_eq!(server.get("/app/", &server.tokens.admin).await.status, 404);
    server.stop().await;
}

#[tokio::test]
async fn files_are_served_to_anyone_with_their_type() {
    let root = frontend(&[
        ("a.js", "let x = '\u{e9}';"),
        ("css/a.css", "b{}"),
        ("a.wasm", "\0asm"),
        ("a.unknown", "?"),
        ("empty.txt", ""),
        ("sp ace.svg", "<svg/>"),
    ]);
    let server = start(config(), Some(&root)).await;
    for (path, kind, text) in [
        (
            "a.js",
            "text/javascript; charset=utf-8",
            "let x = '\u{e9}';",
        ),
        ("css/a.css", "text/css; charset=utf-8", "b{}"),
        ("a.wasm", "application/wasm", "\0asm"),
        ("a.unknown", "application/octet-stream", "?"),
        ("empty.txt", "text/plain; charset=utf-8", ""),
        ("sp%20ace.svg", "image/svg+xml", "<svg/>"),
    ] {
        let path = format!("/_terminal/{path}");
        let reply = server.get(&path, "").await;
        assert_eq!((reply.status, reply.body.as_str()), (200, text), "{path}");
        assert_eq!(reply.header("content-type"), Some(kind));
        assert_eq!(
            reply.header("content-length"),
            Some(text.len().to_string().as_str())
        );
        // Without it a browser could take a file for a script.
        assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
        let tag = reply.header("etag").unwrap();
        for known in [tag.to_owned(), format!("\"no\", W/{tag}"), "*".to_owned()] {
            let headers = [("If-None-Match", known.as_str())];
            let again = server.raw("GET", &path, &headers, "").await;
            assert_eq!((again.status, again.body.as_str()), (304, ""), "{known}");
            assert_eq!(again.header("etag"), Some(tag));
        }
        let headers = [("If-None-Match", "\"no\"")];
        assert_eq!(server.raw("GET", &path, &headers, "").await.status, 200);
        let head = server.raw("HEAD", &path, &[], "").await;
        assert_eq!((head.status, head.body.as_str()), (200, ""));
        assert_eq!(server.raw("POST", &path, &[], "").await.status, 405);
    }
    server.stop().await;
}

/// Nothing outside the directory is served, however it is asked for.
#[tokio::test]
async fn no_path_leads_out_of_the_frontend() {
    let root = frontend(&[
        ("ui/a.js", "a"),
        ("ui/dir/b.js", "b"),
        ("secret.txt", "SECRET"),
    ]);
    let ui = root.path().join("ui");
    let link = |target: &Path, name: &str| {
        std::os::unix::fs::symlink(target, ui.join(name)).unwrap();
    };
    link(&root.path().join("secret.txt"), "leak.txt");
    link(root.path(), "up");
    link(&ui.join("a.js"), "inside.js");
    link(Path::new("missing"), "dangling.js");
    link(Path::new("loop.js"), "loop.js");
    let absolute = root.path().join("secret.txt").display().to_string();
    let server = TestServer::start_with(config(), |builder| builder.frontend_dir(ui.clone())).await;
    let encoded = absolute.replace('/', "%2F");
    let long = "a/".repeat(2000);
    for path in [
        "../secret.txt",
        "%2e%2e/secret.txt",
        "%2E%2E%2Fsecret.txt",
        "..%2fsecret.txt",
        "..%5csecret.txt",
        "..\\secret.txt",
        "dir/../../secret.txt",
        "dir/%2e%2e/a.js",
        "dir%2fb.js",
        "./a.js",
        "/a.js",
        "dir//b.js",
        "a.js/",
        "a.js%00",
        "a.js%0a",
        "%252e%252e/secret.txt",
        "%ff",
        "leak.txt",
        "up/secret.txt",
        "up/ui/a.js/../../secret.txt",
        "dangling.js",
        "loop.js",
        "dir",
        "dir/",
        "",
        "missing.js",
        &absolute,
        &encoded,
        &long,
    ] {
        let reply = server.get(&format!("/_terminal/{path}"), "").await;
        assert!(
            matches!(reply.status, 400 | 404),
            "{path}: {}",
            reply.status
        );
        assert!(!reply.body.contains("SECRET"), "{path}");
        assert!(
            !reply.body.contains(root.path().to_str().unwrap()),
            "{path}"
        );
    }
    // A link within it is fine.
    for path in ["a.js", "dir/b.js", "inside.js"] {
        assert_eq!(
            server.get(&format!("/_terminal/{path}"), "").await.status,
            200
        );
    }
    server.stop().await;
}

/// A pipe would make the reader wait for a writer that never comes.
#[tokio::test]
async fn only_regular_files_are_served() {
    let root = frontend(&[("a.js", "a")]);
    let socket = root.path().join("socket");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let pipe = root.path().join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let server = start(config(), Some(&root)).await;
    for name in ["socket", "pipe"] {
        let reply = server.get(&format!("/_terminal/{name}"), "").await;
        assert_eq!(reply.status, 404, "{name}");
    }
    server.stop().await;
}

#[tokio::test]
async fn without_a_frontend_there_are_no_files() {
    let server = start(config(), None).await;
    assert_eq!(server.get("/_terminal/a.js", "").await.status, 404);
    server.stop().await;
}
