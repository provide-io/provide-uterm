// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Asks a configured service who owns a captured login.
//!
//! The question and the answer are both signed, and the answer repeats the
//! question's nonce. Whatever goes wrong, the session keeps having no owner
//! and the login never waits.

use std::sync::LazyLock;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use crate::pty::PamEvent;
use crate::pycompat::{dumps, loads, DumpsOptions};
use crate::server::{log_info, log_warn, AppState};
use crate::serverauth::{
    build_webhook_signature, verify_webhook_signature, HttpClient, WebhookError,
};

/// Most keys of a login that are looked at.
const MAX_KEYS: usize = 4;
/// The longest key type a key may name inside.
const MAX_KEY_TYPE: usize = 256;
/// Share viewers' subjects start so; an owner of that name would make one of
/// them the owner.
const SHARE_PREFIX: &str = "share:";

const FAILED: &str = "pam_capture_owner_hook_failed_total";
const SUCCEEDED: &str = "pam_capture_owner_hook_success_total";

static KEY_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\Apublickey ([A-Za-z0-9@.-]{1,64}) ([A-Za-z0-9+/]{1,4096}={0,2})\z").ok()
});

/// The keys of a login by type and fingerprint, as `OpenSSH` writes them. A line
/// that is not entirely right is left out: half a key is another key.
fn fingerprints(lines: &[String]) -> Vec<Value> {
    let fingerprint = |line: &String| {
        let line = KEY_LINE.as_ref()?.captures(line)?;
        let (kind, blob) = (line.get(1)?.as_str(), line.get(2)?.as_str());
        let blob = STANDARD.decode(blob).ok()?;
        let (length, rest) = blob.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
        let named = rest.get(..length).filter(|_| length <= MAX_KEY_TYPE)?;
        let digest = STANDARD_NO_PAD.encode(Sha256::digest(&blob));
        (named == kind.as_bytes())
            .then(|| json!({"key_type": kind, "fingerprint": format!("SHA256:{digest}")}))
    };
    lines
        .iter()
        .take(MAX_KEYS)
        .filter_map(fingerprint)
        .collect()
}

/// The changes an answer makes to the session, or why it is no answer.
fn read_answer(body: &[u8], nonce: &str) -> Result<Map<String, Value>, &'static str> {
    let body = std::str::from_utf8(body).ok();
    let answer = body.and_then(|body| loads(body).ok());
    let Value::Object(answer) = answer.ok_or("body_unparseable")? else {
        return Err("body_not_object");
    };
    if answer.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err("nonce_mismatch");
    }
    let field = |name: &str, wrong: &'static str| match answer.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(wrong),
    };
    let owner = field("owner", "owner_not_string")?;
    let visibility = field("visibility", "visibility_not_string")?;
    let mut changes = Map::new();
    if let Some(owner) = owner {
        if owner.starts_with(SHARE_PREFIX) {
            return Err("owner_share_prefix");
        }
        if !is_owner(owner) {
            return Err("owner_pattern");
        }
        changes.insert("owner".to_owned(), owner.into());
    }
    match visibility {
        None => {}
        Some("private" | "operator") => {
            changes.insert("visibility".to_owned(), visibility.into());
        }
        // The service says whose a login is, not that everybody may watch it.
        Some("public") => return Err("visibility_public"),
        Some(_) => return Err("visibility_invalid"),
    }
    Ok(changes)
}

fn is_owner(owner: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._:@-".contains(&byte);
    owner.len() <= 128
        && owner.starts_with(|first: char| first.is_ascii_alphanumeric())
        && owner.bytes().all(allowed)
}

async fn ask(
    state: &AppState,
    event: &PamEvent,
    session_id: &str,
    adopted: bool,
) -> Result<Map<String, Value>, String> {
    let pam = &state.config.pam;
    let configured = pam.capture_owner_hook_url.as_deref();
    let (Some(url), Some(secret)) = (configured, pam.capture_owner_hook_secret.as_ref()) else {
        return Err("not_configured".to_owned());
    };
    let mut random = [0; 16];
    getrandom::getrandom(&mut random).map_err(|_| "no_randomness")?;
    let nonce = URL_SAFE_NO_PAD.encode(random);
    let question = json!({
        "version": 1,
        "action": "capture_owner",
        "nonce": nonce,
        "session_id": session_id,
        "login": {
            "username": event.username,
            "tty": Some(&event.tty).filter(|tty| !tty.is_empty()),
            "pid": event.pid,
            "start_ticks": event.start_ticks,
        },
        "ssh_keys": fingerprints(event.ssh_auth_info.as_deref().unwrap_or_default()),
        "adopted": adopted,
    });
    let body = dumps(&question, &DumpsOptions::WIRE).into_bytes();
    let timestamp = format!("{:.0}", state.clock.wall().floor());
    let signature = build_webhook_signature(secret.expose(), &body, &timestamp);
    let mut headers = HeaderMap::new();
    for (name, value) in [
        ("x-uterm-timestamp", &timestamp),
        ("x-uterm-signature", &signature),
        ("x-uterm-nonce", &nonce),
    ] {
        let value = HeaderValue::from_str(value).map_err(|_| "unusable_header")?;
        headers.insert(name, value);
    }
    let limit = Duration::try_from_secs_f64(pam.capture_owner_hook_timeout_s);
    let limit = limit.unwrap_or(Duration::from_secs(1));
    let client = HttpClient::new(limit, state.egress.clone());
    let answer = client.post(url, headers, body).await;
    let answer = answer.map_err(|error| match error {
        WebhookError::Status(status) => format!("status_{status}"),
        WebhookError::Egress(_) => "egress_blocked".to_owned(),
        WebhookError::TooLarge => "body_too_large".to_owned(),
        WebhookError::Http(text) if text.starts_with("timed out") => "timeout".to_owned(),
        WebhookError::Http(_) | WebhookError::Response(_) | WebhookError::Unsigned => {
            "connection_refused".to_owned()
        }
    })?;
    let signed = verify_webhook_signature(
        secret.expose(),
        &answer.body,
        answer.header("x-uterm-signature"),
        answer.header("x-uterm-timestamp"),
        state.clock.wall(),
    );
    if !signed {
        return Err("signature_invalid".to_owned());
    }
    Ok(read_answer(&answer.body, &nonce)?)
}

/// Finds a session's owner and sets it.
pub(super) async fn resolve(state: AppState, event: PamEvent, session_id: String, adopted: bool) {
    let changes = match ask(&state, &event, &session_id, adopted).await {
        Ok(changes) => changes,
        Err(reason) => {
            log_warn(&format!(
                "pam_capture_owner_hook_failed session_id={session_id} reason={reason}"
            ));
            state.metrics.inc(FAILED, 1);
            return;
        }
    };
    if changes.is_empty() {
        // Nobody owns it, and that is the service's word.
        return;
    }
    match state.registry.update(&session_id, changes).await {
        Ok(_) => {
            log_info(&format!(
                "pam_capture_owner_hook_resolved session_id={session_id}"
            ));
            state.metrics.inc(SUCCEEDED, 1);
        }
        // Most likely the login has ended meanwhile.
        Err(error) => {
            log_warn(&format!(
                "pam_capture_owner_hook_patch_failed session_id={session_id} error={error}"
            ));
            state.metrics.inc(FAILED, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: &str, named: &str) -> String {
        let mut blob = u32::try_from(named.len()).unwrap().to_be_bytes().to_vec();
        blob.extend(named.as_bytes());
        blob.extend([7; 32]);
        format!("publickey {kind} {}", STANDARD.encode(blob))
    }

    #[test]
    fn keys_are_fingerprinted_or_left_out() {
        let good = key("ssh-ed25519", "ssh-ed25519");
        let lines = [
            good.clone(),
            key("ssh-ed25519", "ssh-rsa"),
            format!("{good}\n"),
            "publickey ssh-rsa AAAA".to_owned(),
            good.clone(),
        ];
        let found = fingerprints(&lines);
        // The fifth is over the limit of four.
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["key_type"], "ssh-ed25519");
        let fingerprint = found[0]["fingerprint"].as_str().unwrap();
        assert_eq!(fingerprint.len(), "SHA256:".len() + 43);
        for bad in [
            "",
            "publickey",
            "password x y",
            "publickey a =",
            "publickey a ////",
        ] {
            assert!(fingerprints(&[bad.to_owned()]).is_empty(), "{bad}");
        }
    }

    #[test]
    fn keys_and_answers_are_read_as_in_the_reference() {
        let corpus = super::super::tests::answers();
        let rows = corpus["ssh_keys"].as_array().unwrap();
        assert_eq!(rows.len(), 6);
        for row in rows {
            let found = fingerprints(&[row["line"].as_str().unwrap().to_owned()]);
            let found = found.first().map(|key| &key["fingerprint"]);
            assert_eq!(found.unwrap_or(&Value::Null), &row["fingerprint"], "{row}");
        }
        let rows = corpus["owner_hook"].as_array().unwrap();
        assert_eq!(rows.len(), 21);
        for row in rows {
            let mut answer = row["answer"].clone();
            answer["nonce"] = json!("n");
            let changes = read_answer(answer.to_string().as_bytes(), "n");
            assert_eq!(changes.is_err(), row["refused"] == true, "{row}");
            for (name, value) in changes.iter().flatten() {
                assert_eq!(value, &row[name], "{row}");
            }
            let told = |name: &str| changes.as_ref().is_ok_and(|told| told.contains_key(name));
            for name in ["owner", "visibility"] {
                assert_eq!(told(name), row[name].is_string(), "{row}");
            }
        }
    }

    #[test]
    fn answers_are_judged() {
        let read = |answer: Value| read_answer(answer.to_string().as_bytes(), "n");
        let changes = read(json!({"nonce": "n", "owner": "ada@x", "visibility": "private"}));
        let changes = Value::Object(changes.unwrap());
        assert_eq!(changes, json!({"owner": "ada@x", "visibility": "private"}));
        assert!(read(json!({"nonce": "n", "owner": null}))
            .unwrap()
            .is_empty());
        for (answer, reason) in [
            (json!([]), "body_not_object"),
            (json!({}), "nonce_mismatch"),
            (json!({"nonce": "m"}), "nonce_mismatch"),
            (json!({"nonce": 1}), "nonce_mismatch"),
            (json!({"nonce": "n", "owner": 1}), "owner_not_string"),
            (
                json!({"nonce": "n", "visibility": 1}),
                "visibility_not_string",
            ),
            (
                json!({"nonce": "n", "owner": "share:x:operator"}),
                "owner_share_prefix",
            ),
            (json!({"nonce": "n", "owner": ""}), "owner_pattern"),
            (json!({"nonce": "n", "owner": "a\n"}), "owner_pattern"),
            (json!({"nonce": "n", "owner": "-a"}), "owner_pattern"),
            (
                json!({"nonce": "n", "owner": "a".repeat(129)}),
                "owner_pattern",
            ),
            (
                json!({"nonce": "n", "visibility": "public"}),
                "visibility_public",
            ),
            (
                json!({"nonce": "n", "visibility": "x"}),
                "visibility_invalid",
            ),
        ] {
            assert_eq!(read(answer.clone()), Err(reason), "{answer}");
        }
        assert_eq!(read_answer(b"{", "n"), Err("body_unparseable"));
        assert_eq!(read_answer(b"\xff", "n"), Err("body_unparseable"));
    }

    #[test]
    fn an_answer_that_nests_too_deep_is_none() {
        for (text, want) in crate::pycompat::nestingcorpus::door("owner_hook") {
            let got = match read_answer(text.as_bytes(), "n") {
                Ok(changes) => json!({"owner": changes["owner"]}),
                Err(error) => json!({"error": error}),
            };
            assert_eq!(got, want);
        }
    }
}
