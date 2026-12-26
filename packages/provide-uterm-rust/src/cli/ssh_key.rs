// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm ssh-key`: the keys you log in with through an SSH gateway.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::Method;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::tunnelreg::{unless_stopped, TokenArgs};
use super::{CliError, Console};
use crate::defaults::{SERVER_HOST, SERVER_PORT};
use crate::gateway::Server;
use crate::serverauth::ssh_key_text::{
    clean_name, parse_public_key, without_controls, MAX_KEY_LINE_BYTES,
};
use crate::tunnelclient::expand_user;

const DAY_S: i64 = 86_400;
/// What stays as it is in a part of a URL, as Python's `quote` has it.
const PART: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Arguments of `uterm ssh-key`.
#[derive(Args)]
pub(super) struct SshKeyArgs {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// register a public key
    Add(AddArgs),
    /// show your keys
    List {
        /// for an admin: everybody's
        #[arg(long)]
        all: bool,
        #[command(flatten)]
        account: Account,
    },
    /// remove a key and end its connections
    Remove {
        /// its fingerprint, SHA256:..., or the file of the public key
        #[arg(value_name = "KEY")]
        key: String,
        #[command(flatten)]
        account: Account,
    },
}

#[derive(Args)]
struct AddArgs {
    /// the public key, as in ~/.ssh/id_ed25519.pub
    // Reason: help text, not markdown.
    #[allow(clippy::doc_markdown)]
    #[arg(value_name = "FILE")]
    file: PathBuf,
    /// what to call it [default: the key's comment]
    #[arg(
        long,
        value_name = "NAME",
        default_value = "",
        hide_default_value = true
    )]
    name: String,
    /// for an admin: the person or program the key is for
    #[arg(long, value_name = "SUBJECT")]
    subject: Option<String>,
    /// for an admin: what the key may do
    #[arg(long, value_parser = ["viewer", "operator", "admin"])]
    role: Option<String>,
    /// for an admin: how long the key is good
    #[arg(long, value_name = "DAYS", allow_negative_numbers = true)]
    days: Option<i64>,
    #[command(flatten)]
    account: Account,
}

/// Where somebody is signed in. No `Debug`: it holds a token.
#[derive(Args)]
struct Account {
    /// the server
    #[arg(long, short, value_name = "URL", default_value_t = default_server())]
    server: String,
    /// the authority of its certificate, if private
    #[arg(long, value_name = "FILE")]
    ca: Option<PathBuf>,
    #[command(flatten)]
    token: TokenArgs,
}

fn default_server() -> String {
    format!("http://{SERVER_HOST}:{SERVER_PORT}")
}

fn failed(error: impl std::fmt::Display) -> CliError {
    CliError::Failed(error.to_string())
}

impl Account {
    /// What the server answers; an answer that is a refusal ends the command.
    async fn ask(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, CliError> {
        let token = self.token.read();
        if token.is_empty() {
            return Err(failed("sign in first: give --token or --token-file"));
        }
        let server = Server::new(&self.server, self.ca.as_deref()).map_err(failed)?;
        let removes = method == Method::DELETE;
        let path = format!("/api/ssh-keys{path}");
        let authorization = format!("Bearer {token}");
        let answer = server.ask(method, &path, &authorization, body).await;
        let (status, answer) =
            answer.map_err(|_| failed(format!("{} does not answer", server.origin)))?;
        if status == 200 {
            return Ok(answer);
        }
        let detail = match answer.get("detail") {
            _ if status == 404 && !removes => "this server has no SSH gateway".to_owned(),
            Some(Value::String(detail)) if !detail.is_empty() => detail.clone(),
            None | Some(Value::Null | Value::String(_)) => format!("the server answers {status}"),
            Some(detail) => detail.to_string(),
        };
        Err(failed(without_controls(&detail)))
    }
}

/// The line in `path`, once it is known to be a public key: a private one never
/// leaves this machine.
fn read_key(path: &Path) -> Result<String, CliError> {
    let shown = path.display();
    let whole = path.to_str().map_or_else(|| path.to_owned(), expand_user);
    let file = std::fs::File::open(whole).map_err(|e| failed(format!("{shown}: {e}")))?;
    let mut line = Vec::new();
    file.take(MAX_KEY_LINE_BYTES as u64 + 1)
        .read_to_end(&mut line)
        .map_err(|e| failed(format!("{shown}: {e}")))?;
    let line = String::from_utf8_lossy(&line).into_owned();
    parse_public_key(&line).map_err(|e| failed(format!("{shown}: {e}")))?;
    Ok(line)
}

/// Runs `uterm ssh-key`.
pub(super) async fn run_ssh_key(
    args: SshKeyArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let act = async {
        match args.action {
            Action::Add(args) => add(args, console).await,
            Action::List { all, account } => {
                let path = if all { "?all=true" } else { "" };
                let keys = account.ask(Method::GET, path, None).await?;
                show(keys.as_array().map_or(&[], Vec::as_slice), console)
            }
            Action::Remove { key, account } => remove(&key, &account, console).await,
        }
    };
    unless_stopped(shutdown, act).await.map(|_| ())
}

async fn add(args: AddArgs, console: &Console) -> Result<(), CliError> {
    let line = read_key(&args.file)?;
    let key = parse_public_key(&line).map_err(failed)?;
    let file = args.file.file_stem().unwrap_or_default().to_string_lossy();
    let mut body = json!({
        "public_key": key.text,
        "name": match args.name.as_str() {
            "" => clean_name(comment(&line)).unwrap_or(&file),
            name => name,
        },
    });
    match (args.subject, args.role, args.days) {
        (None, None, None) => {}
        (Some(subject), Some(role), Some(days)) => {
            body["subject"] = subject.into();
            body["role"] = role.into();
            body["expires_in_s"] = days.saturating_mul(DAY_S).into();
        }
        _ => {
            return Err(failed(
                "a key for somebody else needs --subject, --role and --days",
            ))
        }
    }
    let added = args.account.ask(Method::POST, "", Some(&body)).await?;
    show(&[added], console)
}

/// What stands after the type and the key.
fn comment(line: &str) -> &str {
    let mut rest = line.trim_start();
    for _ in 0..2 {
        let word = rest.find(char::is_whitespace).unwrap_or(rest.len());
        rest = rest
            .split_at_checked(word)
            .map_or("", |(_, rest)| rest.trim_start());
    }
    rest.trim_end()
}

async fn remove(key: &str, account: &Account, console: &Console) -> Result<(), CliError> {
    let fingerprint = if key.starts_with("SHA256:") {
        key.to_owned()
    } else {
        let line = read_key(Path::new(key))?;
        parse_public_key(&line).map_err(failed)?.fingerprint
    };
    let path = format!("/{}", utf8_percent_encode(&fingerprint, PART));
    account.ask(Method::DELETE, &path, None).await?;
    console.line(&format!("removed {}", without_controls(&fingerprint)))?;
    Ok(())
}

fn show(keys: &[Value], console: &Console) -> Result<(), CliError> {
    if keys.is_empty() {
        console.line("no keys")?;
    }
    for key in keys {
        let text = |name: &str| key.get(name).and_then(Value::as_str).unwrap_or_default();
        let lines = [
            format!("{}  {}", text("fingerprint"), text("name")),
            format!(
                "    {} ({}){}{}",
                text("subject_id"),
                text("role"),
                until(key.get("expires_at").and_then(Value::as_f64)),
                match text("refused") {
                    "" => String::new(),
                    "idle_key" => "; NOT GOOD until its holder signs in".to_owned(),
                    "expired_key" => "; EXPIRED".to_owned(),
                    other => format!("; {other}"),
                },
            ),
        ];
        for line in lines {
            console.line(&without_controls(&line))?;
        }
    }
    Ok(())
}

/// The day of so many seconds, in UTC.
fn until(seconds: Option<f64>) -> String {
    let day = |seconds: f64| {
        let since = jiff::SignedDuration::try_from_secs_f64(seconds).ok()?;
        let at = jiff::Timestamp::from_duration(since).ok()?;
        Some(at.strftime("%Y-%m-%d").to_string())
    };
    let day = seconds.and_then(day);
    day.map_or_else(String::new, |day| format!(", until {day}"))
}
