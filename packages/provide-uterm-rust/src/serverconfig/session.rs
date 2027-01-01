// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One hosted session's definition.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use regex::Regex;

use super::error::{ConfigError, ErrorDetail, ErrorKind};
use super::field::{at_least, Field, Read, Reader};
use super::value::{ConfigValue, ConnectorConfig, Table};
use crate::people::canonical_tenant_id;
use crate::pycompat::{str_repr, strip};

/// The longest session id in UTF-8 bytes, the same in every port: a retired
/// recording's name must still fit a file name.
pub const MAX_SESSION_ID_BYTES: usize = 200;

/// The connector types every server has.
pub const BUILTIN_CONNECTOR_TYPES: [&str; 6] =
    ["external", "shell", "ssh", "telnet", "ushell", "websocket"];

/// Those only an admin has to do with. Their commands work with the server's own
/// rights: they fetch whatever address they are told.
pub const ADMIN_ONLY_CONNECTOR_TYPES: [&str; 1] = ["ushell"];

/// Those that reach the server's own machine, where the files of every tenant
/// are. Only an admin of the whole server sets such a session up; whoever else
/// has to do with it is judged as for any other.
pub const HOST_CONNECTOR_TYPES: [&str; 2] = ["pty", "pty_capture"];

/// Letters and digits of any script, `_` and `-`. A combining mark is none of
/// them, nor is a number that is no digit, such as `²`: the
/// terminal's routes do not take it.
static SESSION_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\A[\p{L}\p{Nd}\p{Nl}_\-]+\z").ok());

literal! {
    /// Who may type into a session.
    pub enum SessionInputMode {
        /// Any connected browser with the role to.
        #[default]
        Open = "open",
        /// Only the holder of a hijack lease.
        Hijack = "hijack",
    }
}

literal! {
    /// Who may see a session.
    pub enum Visibility {
        /// Everyone signed in.
        #[default]
        Public = "public",
        /// Operators.
        Operator = "operator",
        /// Its owner and administrators.
        Private = "private",
    }
}

literal! {
    /// What happens to the keys typed while someone else holds the session.
    pub enum KeystrokeQueue {
        /// They are shown.
        #[default]
        Display = "display",
        /// They are typed on transfer.
        Replay = "replay",
    }
}

/// The connector types registered besides the built-in ones.
///
/// While none is, a session's type is not checked, as in the reference: a
/// plug-in may still register it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorTypes(BTreeSet<String>);

impl<S: Into<String>> FromIterator<S> for ConnectorTypes {
    fn from_iter<I: IntoIterator<Item = S>>(names: I) -> Self {
        Self(names.into_iter().map(Into::into).collect())
    }
}

impl ConnectorTypes {
    fn check(&self, name: &str, session_id: &str) -> Result<(), ErrorDetail> {
        if self.0.is_empty() || self.0.contains(name) || BUILTIN_CONNECTOR_TYPES.contains(&name) {
            return Ok(());
        }
        let mut valid: BTreeSet<&str> = self.0.iter().map(String::as_str).collect();
        valid.extend(BUILTIN_CONNECTOR_TYPES);
        let valid: Vec<String> = valid.into_iter().map(str_repr).collect();
        Err(ErrorDetail::value(format!(
            "invalid connector_type for {}: {} \u{2014} must be one of [{}]",
            str_repr(label(session_id)),
            str_repr(name),
            valid.join(", ")
        )))
    }
}

fn label(session_id: &str) -> &str {
    if session_id.is_empty() {
        "<unknown>"
    } else {
        session_id
    }
}

/// A named session the server hosts.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionDefinition {
    /// Its id: letters, digits, `_` and `-`.
    pub session_id: String,
    /// Its name; the id if none is given.
    pub display_name: String,
    /// What it connects to.
    pub connector_type: String,
    /// The connector's settings. A key of the table that is not a setting of
    /// the session ends up here.
    pub connector_config: ConnectorConfig,
    /// Who may type.
    pub input_mode: SessionInputMode,
    /// Start it with the server.
    pub auto_start: bool,
    /// Its labels.
    pub tags: Vec<String>,
    /// Record it; `None` follows `recording.enabled_by_default`.
    pub recording_enabled: Option<bool>,
    /// When it was made.
    pub created_at: Timestamp,
    /// Whose it is.
    pub owner: Option<String>,
    /// The tenant it is of: people of another do not reach it, and an owner is
    /// somebody of this one. `None` for no tenant.
    pub tenant_id: Option<String>,
    /// Who may see it.
    pub visibility: Visibility,
    /// Remove it once it stops.
    pub ephemeral: bool,
    /// Show who is watching.
    pub presence: bool,
    /// How long its holder may be idle before it is passed on.
    pub auto_transfer_idle_s: i64,
    /// What happens to keys typed meanwhile.
    pub keystroke_queue: KeystrokeQueue,
    /// Ask before replaying a private queue in the browser.
    pub keystroke_replay_confirm: bool,
}

fn check_session_id(value: &str) -> Result<String, ErrorDetail> {
    let id = strip(value);
    if id.is_empty() {
        return Err(ErrorDetail::value(
            "session_id is required for each [[sessions]] entry",
        ));
    }
    session_id_fault(id).map_or_else(|| Ok(id.to_owned()), |fault| Err(ErrorDetail::value(fault)))
}

/// Why no session can have this id, blanks around it included.
pub(crate) fn session_id_fault(id: &str) -> Option<String> {
    let rule = if !SESSION_ID.as_ref().is_some_and(|regex| regex.is_match(id)) {
        "match ^[\\w\\-]+$".to_owned()
    } else if id.len() > MAX_SESSION_ID_BYTES {
        format!("be at most {MAX_SESSION_ID_BYTES} bytes (UTF-8)")
    } else {
        return None;
    };
    Some(format!("session_id must {rule}, got: {}", str_repr(id)))
}

/// The tenant that a setting names, `None` when it names none.
#[allow(clippy::needless_pass_by_value)] // Reason: the shape of every check.
pub(super) fn configured_tenant_id(value: Option<String>) -> Result<Option<String>, ErrorDetail> {
    let given = value.as_deref().unwrap_or_default();
    match canonical_tenant_id(given) {
        None if !strip(given).is_empty() => Err(ErrorDetail::value(format!(
            "tenant_id must match ^[A-Za-z0-9][A-Za-z0-9_.-]{{0,127}}$, got: {}",
            str_repr(given)
        ))),
        tenant => Ok(tenant.map(str::to_owned)),
    }
}

/// Every setting of the session, which decides what is a connector's.
const FIELDS: [&str; 17] = [
    "session_id",
    "display_name",
    "connector_type",
    "connector_config",
    "input_mode",
    "auto_start",
    "tags",
    "recording_enabled",
    "created_at",
    "owner",
    "tenant_id",
    "visibility",
    "ephemeral",
    "presence",
    "auto_transfer_idle_s",
    "keystroke_queue",
    "keystroke_replay_confirm",
];

/// Moves the keys that are not the session's into `connector_config`, where
/// they win over the ones already there.
fn collect_connector_config(table: &Table) -> Table {
    let mut own = Table::new();
    let mut loose = Table::new();
    for (key, value) in table {
        let target = if FIELDS.contains(&key.as_str()) {
            &mut own
        } else {
            &mut loose
        };
        target.insert(key.clone(), value.clone());
    }
    if !loose.is_empty() {
        let entry = own.entry("connector_config".to_owned());
        // Something other than a table is left to be refused.
        if let ConfigValue::Table(config) = entry.or_insert(ConfigValue::Table(Table::new())) {
            config.extend(loose);
        }
    }
    if matches!(own.get("display_name"), Some(ConfigValue::Null)) {
        own.shift_remove("display_name");
    }
    own
}

/// A mode whose refusal quotes the value and names the session.
fn read_quoted<T: Field>(
    value: Quoted<T>,
    session_id: &str,
    what: &str,
    repr: impl Fn(&ConfigValue) -> String,
) -> Result<Quoted<T>, ErrorDetail> {
    match value {
        Quoted::Read(value) => Ok(Quoted::Read(value)),
        Quoted::Refused(value) => Err(ErrorDetail::value(format!(
            "invalid {what} for {}: {}",
            label(session_id),
            repr(&value)
        ))),
    }
}

enum Quoted<T> {
    Read(T),
    Refused(ConfigValue),
}

impl<T: Field> Quoted<T> {
    fn into_read(self) -> Option<T> {
        match self {
            Self::Read(value) => Some(value),
            Self::Refused(_) => None,
        }
    }
}

impl<T: Field> Field for Quoted<T> {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        Ok(T::read(value, known).map_or_else(|_| Self::Refused(value.clone()), Self::Read))
    }

    fn dump(&self) -> ConfigValue {
        match self {
            Self::Read(value) => value.dump(),
            Self::Refused(value) => value.clone(),
        }
    }
}

impl Field for SessionDefinition {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        let collected = value.as_table().map(collect_connector_config);
        let collected = collected.map(ConfigValue::Table);
        let mut reader = Reader::new(
            collected.as_ref().unwrap_or(value),
            "SessionDefinition",
            known,
        )?;
        let session_id = reader.required("session_id", |id: String| check_session_id(&id));
        let id = session_id.clone().unwrap_or_default();
        let display_name = reader.field("display_name", String::new, Ok);
        let connector_type = reader.field(
            "connector_type",
            || "shell".to_owned(),
            |name: String| {
                let name = Some(strip(&name))
                    .filter(|n| !n.is_empty())
                    .unwrap_or("shell");
                if name == "external"
                    && (id.len() > 64
                        || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                        || !id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)))
                {
                    return Err(ErrorDetail::value("invalid external session id".to_owned()));
                }
                known.check(name, &id).map(|()| name.to_owned())
            },
        );
        let external = connector_type.as_deref() == Some("external");
        let connector_config =
            reader.field("connector_config", ConnectorConfig::default, |config| {
                if external && !config.0.is_empty() {
                    return Err(ErrorDetail::value(
                        "external sessions do not accept connector_config".to_owned(),
                    ));
                }
                Ok(config)
            });
        let input_mode = reader.field(
            "input_mode",
            || Quoted::Read(SessionInputMode::Open),
            |value| read_quoted(value, &id, "input_mode", ConfigValue::text),
        );
        let auto_start = reader.field("auto_start", || true, Ok);
        let tags = reader.field("tags", Vec::new, Ok);
        let recording_enabled = reader.field("recording_enabled", || None, Ok);
        let created_at = reader.field("created_at", Timestamp::now, Ok);
        let owner = reader.field("owner", || None, Ok);
        let tenant_id = reader.field("tenant_id", || None, configured_tenant_id);
        let visibility = reader.field(
            "visibility",
            || Quoted::Read(Visibility::Public),
            |value| read_quoted(value, &id, "visibility", ConfigValue::repr),
        );
        let ephemeral = reader.field("ephemeral", || false, Ok);
        let presence = reader.field("presence", || false, Ok);
        let auto_transfer_idle_s = reader.field(
            "auto_transfer_idle_s",
            || 30,
            at_least(0, "auto_transfer_idle_s must be >= 0"),
        );
        let keystroke_queue = reader.field("keystroke_queue", KeystrokeQueue::default, Ok);
        let confirm = reader.field("keystroke_replay_confirm", || true, Ok);
        let errors = reader.finish();
        if !errors.is_empty() {
            return Err(errors);
        }
        let read = || {
            Some(Self {
                session_id: session_id?,
                display_name: display_name.filter(|n| !n.is_empty()).unwrap_or(id),
                connector_type: connector_type?,
                connector_config: connector_config?,
                input_mode: if external {
                    SessionInputMode::Hijack
                } else {
                    input_mode?.into_read()?
                },
                auto_start: !external && auto_start?,
                tags: tags?,
                recording_enabled: recording_enabled?,
                created_at: created_at?,
                owner: owner?,
                tenant_id: tenant_id?,
                visibility: visibility?.into_read()?,
                ephemeral: ephemeral?,
                presence: presence?,
                auto_transfer_idle_s: auto_transfer_idle_s?,
                keystroke_queue: keystroke_queue?,
                keystroke_replay_confirm: confirm?,
            })
        };
        read().ok_or(errors)
    }

    fn dump(&self) -> ConfigValue {
        let values = [
            self.session_id.dump(),
            self.display_name.dump(),
            self.connector_type.dump(),
            self.connector_config.dump(),
            self.input_mode.dump(),
            self.auto_start.dump(),
            self.tags.dump(),
            self.recording_enabled.dump(),
            self.created_at.dump(),
            self.owner.dump(),
            self.tenant_id.dump(),
            self.visibility.dump(),
            self.ephemeral.dump(),
            self.presence.dump(),
            self.auto_transfer_idle_s.dump(),
            self.keystroke_queue.dump(),
            self.keystroke_replay_confirm.dump(),
        ];
        let names = FIELDS.iter().map(|&name| name.to_owned());
        ConfigValue::Table(names.zip(values).collect())
    }
}

impl SessionDefinition {
    /// Reads and checks a definition.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Invalid`] with every refusal.
    pub fn from_value(value: &ConfigValue, known: &ConnectorTypes) -> Result<Self, ConfigError> {
        <Self as Field>::read(value, known).map_err(ConfigError::Invalid)
    }

    /// Every setting as a document. It holds the connector's secrets in
    /// clear.
    #[must_use]
    pub fn to_value(&self) -> ConfigValue {
        Field::dump(self)
    }

    /// The session a server without a config hosts.
    pub(crate) fn provide_shell() -> Self {
        Self {
            session_id: "provide-shell".to_owned(),
            display_name: "ushell".to_owned(),
            connector_type: "shell".to_owned(),
            connector_config: ConnectorConfig::default(),
            input_mode: SessionInputMode::Open,
            auto_start: true,
            tags: vec!["shell".to_owned(), "reference".to_owned()],
            recording_enabled: None,
            created_at: Timestamp::now(),
            owner: None,
            tenant_id: None,
            visibility: Visibility::Public,
            ephemeral: false,
            presence: false,
            auto_transfer_idle_s: 30,
            keystroke_queue: KeystrokeQueue::Display,
            keystroke_replay_confirm: true,
        }
    }
}

/// A number above this is milliseconds, as Pydantic reads one.
const MILLISECONDS_FROM: f64 = 2e10;

fn from_epoch(value: f64) -> Option<Timestamp> {
    let seconds = if value.abs() > MILLISECONDS_FROM {
        value / 1000.0
    } else {
        value
    };
    let span = jiff::SignedDuration::try_from_secs_f64(seconds).ok()?;
    Timestamp::from_duration(span).ok()
}

/// A time without an offset is UTC.
fn from_text(text: &str) -> Option<Timestamp> {
    if let Ok(number) = text.parse::<f64>() {
        return from_epoch(number);
    }
    if let Ok(time) = text.parse::<Timestamp>() {
        return Some(time);
    }
    let civil: DateTime = text.parse().ok()?;
    TimeZone::UTC.to_timestamp(civil).ok()
}

impl Field for Timestamp {
    fn read(value: &ConfigValue, _: &ConnectorTypes) -> Read<Self> {
        #[allow(clippy::cast_precision_loss)] // microseconds until year 2255
        let parsed = match value {
            ConfigValue::Str(text) => from_text(text),
            ConfigValue::Datetime(value) if value.date.is_some() => from_text(&value.to_string()),
            ConfigValue::Int(value) => from_epoch(*value as f64),
            ConfigValue::Float(value) => from_epoch(*value),
            _ => {
                return Err(vec![ErrorDetail::new(
                    ErrorKind::DatetimeType,
                    "Input should be a valid datetime",
                )])
            }
        };
        parsed.ok_or_else(|| {
            vec![ErrorDetail::new(
                ErrorKind::DatetimeParsing,
                "Input should be a valid datetime",
            )]
        })
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Str(self.to_string())
    }
}
