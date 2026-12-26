// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One session's file: its content, and what is accepted as such.
//!
//! A file is judged by the JSON in it, not by what a lenient reader would
//! make of it. `format` is the contract between builds: a newer one is
//! refused. Builds of one format may differ in the definition's keys, since
//! an upgrade restarts the server on the files the older build wrote: a key
//! this build does not know is skipped, never taken for a connector setting,
//! and a missing one takes its default, except those of [`REQUIRED_KEYS`].

use std::borrow::Cow;
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{json, Map, Number, Value};
use thiserror::Error;

use super::files::MAX_RECORD_BYTES;
use crate::people::canonical_tenant_id;
use crate::pycompat::loads_strict;
use crate::serverconfig::{ConfigError, ConfigValue, ConnectorTypes, Loc, SessionDefinition};

/// The format written, and the newest one read. A change that an older build
/// could not read safely, other than a definition key more or less, is a new
/// format.
pub const FORMAT_VERSION: i64 = 1;

/// The keys of the definition a file must have: a default would change what
/// the session connects to or who may read it.
pub const REQUIRED_KEYS: [&str; 6] = [
    "session_id",
    "connector_type",
    "connector_config",
    "owner",
    "tenant_id",
    "visibility",
];

/// The connector of the sessions kept.
pub(super) const CONNECTOR: &str = "pty_capture";

const MAX_ID_BYTES: usize = 200;

/// `pam-<user>-capture-<pid>-<start ticks>`.
static PAM_CAPTURE_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\Apam-([A-Za-z0-9_-]+)-capture-([0-9]+)-([0-9]+)\z").ok());

/// A time as RFC 3339 writes it. Whether the day exists is checked by reading
/// it.
static RFC3339: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-5][0-9](\.[0-9]{1,9})?(Z|[+-]([01][0-9]|2[0-3]):[0-5][0-9])\z",
    )
    .ok()
});

/// The process of a login: a pid used again has another start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LoginIdentity {
    /// The pid.
    pub pid: i64,
    /// When it started, in clock ticks since boot.
    pub start_ticks: i64,
}

/// The login a PAM capture session's id names, `None` for any other id.
#[must_use]
pub fn login_identity(session_id: &str) -> Option<LoginIdentity> {
    let id = PAM_CAPTURE_ID.as_ref()?.captures(session_id)?;
    let number = |group| id.get(group)?.as_str().parse().ok();
    (session_id.len() <= MAX_ID_BYTES).then_some(LoginIdentity {
        pid: number(2)?,
        start_ticks: number(3)?,
    })
}

/// The user a PAM capture session's id names, `None` for any other id.
#[must_use]
pub fn pam_user(session_id: &str) -> Option<&str> {
    let id = PAM_CAPTURE_ID.as_ref()?.captures(session_id)?;
    Some(id.get(1)?.as_str())
}

/// Why something is not a record this server wrote or could write.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct RecordError(pub(super) Cow<'static, str>);

fn refuse<T>(why: impl Into<Cow<'static, str>>) -> Result<T, RecordError> {
    Err(RecordError(why.into()))
}

fn require(condition: bool, why: &'static str) -> Result<(), RecordError> {
    if condition {
        Ok(())
    } else {
        refuse(why)
    }
}

/// Which of the two files of a session a record is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    /// A session that exists.
    Live,
    /// One that has ended.
    Previous,
}

impl RecordKind {
    /// Its name in the file, and of the directory.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Previous => "previous",
        }
    }
}

/// One capture session as its file holds it.
///
/// `Debug` leaves out what was on the screen.
#[derive(Clone, PartialEq)]
pub struct CaptureRecord {
    /// The session.
    pub definition: SessionDefinition,
    /// What its recording goes under, kept across a restart.
    pub recording_instance: String,
    /// Its last screen as ANSI text, `None` until there is one.
    pub screen: Option<String>,
    /// How wide the screen is, 0 without one.
    pub cols: u32,
    /// How high the screen is, 0 without one.
    pub rows: u32,
    /// The rows that scrolled off above it.
    pub scrollback: Vec<String>,
    /// When the screen was saved, in Unix seconds, 0 without one.
    pub saved_at: f64,
    /// When the session ended, in Unix seconds; `None` while it exists.
    pub ended_at: Option<f64>,
    /// The definition's keys that this build does not know, from the file of
    /// a newer one.
    pub ignored_keys: Vec<String>,
}

impl fmt::Debug for CaptureRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureRecord")
            .field("definition", &self.definition)
            .field("recording_instance", &self.recording_instance)
            .field("screen_bytes", &self.screen.as_ref().map(String::len))
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("scrollback_rows", &self.scrollback.len())
            .field("saved_at", &self.saved_at)
            .field("ended_at", &self.ended_at)
            .field("ignored_keys", &self.ignored_keys)
            .finish()
    }
}

/// What a listing says of a previous session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    /// The session's id.
    pub id: String,
    /// Its name.
    pub display_name: String,
    /// Whose it was.
    pub owner: Option<String>,
    /// The tenant it was of.
    pub tenant_id: Option<String>,
    /// When it ended, in Unix seconds.
    pub ended_at: Option<f64>,
    /// How wide its last screen is.
    pub cols: u32,
    /// How high its last screen is.
    pub rows: u32,
}

impl CaptureRecord {
    /// A record of `definition` without a screen yet.
    #[must_use]
    pub fn new(definition: SessionDefinition, recording_instance: impl Into<String>) -> Self {
        Self {
            definition,
            recording_instance: recording_instance.into(),
            screen: None,
            cols: 0,
            rows: 0,
            scrollback: Vec::new(),
            saved_at: 0.0,
            ended_at: None,
            ignored_keys: Vec::new(),
        }
    }

    /// The id of the session.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.definition.session_id
    }

    /// What a listing says of it.
    #[must_use]
    pub fn summary(&self) -> Summary {
        Summary {
            id: self.definition.session_id.clone(),
            display_name: self.definition.display_name.clone(),
            owner: self.definition.owner.clone(),
            tenant_id: self.definition.tenant_id.clone(),
            ended_at: self.ended_at,
            cols: self.cols,
            rows: self.rows,
        }
    }

    /// The record without what was on the screen, as a listing keeps it.
    pub(super) fn without_screen(&self) -> Self {
        Self {
            definition: self.definition.clone(),
            recording_instance: self.recording_instance.clone(),
            screen: None,
            scrollback: Vec::new(),
            ignored_keys: Vec::new(),
            ..*self
        }
    }

    /// The file's content, with this scrollback.
    fn to_json(&self, scrollback: &[String]) -> Result<Value, RecordError> {
        let id = self.session_id();
        let Some(login) = login_identity(id) else {
            return refuse(format!("not a PAM capture session: {id}"));
        };
        let time = |time: f64, why| {
            let number = Number::from_f64(time).filter(|_| time >= 0.0);
            number.map_or_else(|| refuse(why), Ok)
        };
        let Some(session) = self.definition.to_value().to_json() else {
            return refuse("bad session");
        };
        let screen = match &self.screen {
            None => Value::Null,
            Some(_) if !valid_size(self.cols) || !valid_size(self.rows) => {
                return refuse("bad screen")
            }
            Some(ansi) => json!({"ansi": ansi, "cols": self.cols, "rows": self.rows}),
        };
        let kind = match self.ended_at {
            None => RecordKind::Live,
            Some(_) => RecordKind::Previous,
        };
        let mut data = Map::new();
        data.insert("format".to_owned(), FORMAT_VERSION.into());
        data.insert("kind".to_owned(), kind.as_str().into());
        data.insert("session".to_owned(), session);
        data.insert(
            "recording_instance".to_owned(),
            self.recording_instance.clone().into(),
        );
        data.insert(
            "login".to_owned(),
            json!({"pid": login.pid, "start_ticks": login.start_ticks}),
        );
        data.insert("screen".to_owned(), screen);
        data.insert("scrollback".to_owned(), scrollback.into());
        data.insert(
            "saved_at".to_owned(),
            time(self.saved_at, "bad saved_at")?.into(),
        );
        if let Some(ended_at) = self.ended_at {
            data.insert(
                "ended_at".to_owned(),
                time(ended_at, "bad ended_at")?.into(),
            );
        }
        Ok(Value::Object(data))
    }

    /// The file's bytes, at most [`MAX_RECORD_BYTES`]. The scrollback is left
    /// out if it makes them too many: the screen matters more.
    ///
    /// # Errors
    ///
    /// The session is not a PAM capture session, which alone has a file, or
    /// the record is not one that could be read again.
    pub fn encode(&self) -> Result<Vec<u8>, RecordError> {
        let encode = |scrollback| {
            let data = self.to_json(scrollback)?;
            Ok(data.to_string().into_bytes())
        };
        let mut content = encode(&self.scrollback)?;
        if content.len() > MAX_RECORD_BYTES && !self.scrollback.is_empty() {
            content = encode(&[])?;
        }
        if content.len() > MAX_RECORD_BYTES {
            return refuse(format!("{} bytes is too large", content.len()));
        }
        Ok(content)
    }

    /// Reads the file of `session_id`.
    ///
    /// The id in it must be that one, a PAM capture session's whose login is
    /// the one beside it, and the definition a capture session's.
    ///
    /// # Errors
    ///
    /// The bytes are not what this server, or another build of it, writes.
    pub fn parse(content: &[u8], session_id: &str, kind: RecordKind) -> Result<Self, RecordError> {
        // Not UTF-8, not JSON (NaN included) and nested too deep are all this.
        let Ok(Value::Object(mut data)) = loads_strict(content) else {
            return refuse("not an object");
        };
        match data.get("format").and_then(Value::as_i64) {
            None | Some(..=0) => return refuse("unknown format"),
            Some(FORMAT_VERSION) => {}
            Some(newer) => return refuse(format!("newer format: {newer}")),
        }
        if data.get("kind").and_then(Value::as_str) != Some(kind.as_str()) {
            return refuse(format!("not a {} record", kind.as_str()));
        }
        let (definition, ignored_keys) = parse_session(data.get("session"), session_id)?;
        require(
            login_matches(data.get("login"), session_id),
            "login is not the one the id names",
        )?;
        let instance = data.get("recording_instance").and_then(Value::as_str);
        let Some(instance) = instance.filter(|instance| !instance.is_empty()) else {
            return refuse("bad recording instance");
        };
        let mut record = Self::new(definition, instance);
        record.ignored_keys = ignored_keys;
        match data.remove("screen") {
            None | Some(Value::Null) => {}
            Some(screen) => {
                let Some((ansi, cols, rows)) = parse_screen(screen) else {
                    return refuse("bad screen");
                };
                (record.screen, record.cols, record.rows) = (Some(ansi), cols, rows);
            }
        }
        let scrollback = data.remove("scrollback").and_then(strings);
        let Some(scrollback) = scrollback else {
            return refuse("bad scrollback");
        };
        record.scrollback = scrollback;
        let Some(saved_at) = data.get("saved_at").and_then(time) else {
            return refuse("bad saved_at");
        };
        record.saved_at = saved_at;
        record.ended_at = data.get("ended_at").and_then(time);
        // There in a previous record and only there, and a time.
        let ended = record.ended_at.is_some();
        require(
            data.contains_key("ended_at") == ended && ended == (kind == RecordKind::Previous),
            "bad ended_at",
        )?;
        Ok(record)
    }
}

/// Whether a screen can be this wide or high.
pub(super) fn valid_size(cells: u32) -> bool {
    cells > 0 && i32::try_from(cells).is_ok()
}

/// A finite, non-negative number of seconds.
fn time(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|time| time.is_finite() && *time >= 0.0)
}

fn strings(value: Value) -> Option<Vec<String>> {
    let Value::Array(items) = value else {
        return None;
    };
    let items = items.into_iter().map(|item| match item {
        Value::String(text) => Some(text),
        _ => None,
    });
    items.collect()
}

fn login_matches(login: Option<&Value>, session_id: &str) -> bool {
    let Some(login) = login.and_then(Value::as_object).filter(|l| l.len() == 2) else {
        return false;
    };
    let number = |name| login.get(name).and_then(Value::as_i64);
    login_identity(session_id).is_some_and(|identity| {
        number("pid") == Some(identity.pid) && number("start_ticks") == Some(identity.start_ticks)
    })
}

fn parse_screen(screen: Value) -> Option<(String, u32, u32)> {
    let Value::Object(mut screen) = screen else {
        return None;
    };
    let size = |name| {
        let cells = u32::try_from(screen.get(name)?.as_i64()?).ok()?;
        valid_size(cells).then_some(cells)
    };
    let (cols, rows) = (size("cols")?, size("rows")?);
    if screen.len() != 3 {
        return None;
    }
    match screen.remove("ansi") {
        Some(Value::String(ansi)) => Some((ansi, cols, rows)),
        _ => None,
    }
}

/// Whether the value of a definition's key is of its JSON type, `None` if
/// there is no such key.
fn well_typed(name: &str, value: &Value) -> Option<bool> {
    let one_of = |names: &[&str]| value.as_str().is_some_and(|text| names.contains(&text));
    Some(match name {
        "session_id" | "display_name" | "connector_type" => value.is_string(),
        "connector_config" => value.is_object(),
        "input_mode" => one_of(&["open", "hijack"]),
        "auto_start" | "ephemeral" | "presence" | "keystroke_replay_confirm" => value.is_boolean(),
        "tags" => value
            .as_array()
            .is_some_and(|tags| tags.iter().all(Value::is_string)),
        "recording_enabled" => value.is_null() || value.is_boolean(),
        "created_at" => value
            .as_str()
            .is_some_and(|text| RFC3339.as_ref().is_some_and(|regex| regex.is_match(text))),
        "owner" => value.is_null() || value.is_string(),
        "tenant_id" => {
            value.is_null()
                || value
                    .as_str()
                    .is_some_and(|id| canonical_tenant_id(id) == Some(id))
        }
        "visibility" => one_of(&["public", "operator", "private"]),
        "auto_transfer_idle_s" => value.as_i64().is_some(),
        "keystroke_queue" => one_of(&["display", "replay"]),
        _ => return None,
    })
}

/// The definition, and the keys that this build does not know.
fn parse_session(
    session: Option<&Value>,
    session_id: &str,
) -> Result<(SessionDefinition, Vec<String>), RecordError> {
    let Some(session) = session.and_then(Value::as_object) else {
        return refuse("bad session");
    };
    let bad = |name: &str| refuse(format!("bad session: {name}"));
    for name in REQUIRED_KEYS {
        if !session.contains_key(name) {
            return bad(name);
        }
    }
    let text = |name| session.get(name).and_then(Value::as_str);
    require(
        text("session_id") == Some(session_id),
        "session id is not the file's name",
    )?;
    require(
        text("connector_type") == Some(CONNECTOR),
        "not a capture session",
    )?;
    let mut known = Map::new();
    let mut ignored = Vec::new();
    for (name, value) in session {
        match well_typed(name, value) {
            None => ignored.push(name.clone()),
            Some(true) => {
                known.insert(name.clone(), value.clone());
            }
            Some(false) => return bad(name),
        }
    }
    ignored.sort_unstable();
    let known = ConfigValue::from(&Value::Object(known));
    // Refuses what the types do not show, such as a day that does not exist.
    match SessionDefinition::from_value(&known, &ConnectorTypes::default()) {
        Ok(definition) => Ok((definition, ignored)),
        Err(ConfigError::Invalid(errors)) => {
            match errors.first().and_then(|error| error.loc.first()) {
                Some(Loc::Key(name)) => bad(name),
                _ => refuse("bad session"),
            }
        }
        Err(_) => refuse("bad session"),
    }
}
