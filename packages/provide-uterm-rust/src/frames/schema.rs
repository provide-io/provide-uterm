// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Frame structs, one per model of the Python `AnyFrame` union.

use std::collections::BTreeMap;
use std::fmt;

use serde::ser::Error as _; // codespell:ignore ser
use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::codec::{debug_frame, take_field, write_field, ExtraPolicy, Frame, FrameError};
use super::Payload;

/// Wire `type` of [`TermFrame`].
pub const TYPE_TERM: &str = "term";
/// Wire `type` of [`InputFrame`].
pub const TYPE_INPUT: &str = "input";
/// Wire `type` of [`SnapshotReqFrame`].
pub const TYPE_SNAPSHOT_REQ: &str = "snapshot_req";
/// Wire `type` of [`SnapshotFrame`].
pub const TYPE_SNAPSHOT: &str = "snapshot";
/// Wire `type` of [`ControlFrame`].
pub const TYPE_CONTROL: &str = "control";
/// Wire `type` of [`HijackStateFrame`].
pub const TYPE_HIJACK_STATE: &str = "hijack_state";
/// Wire `type` of [`HijackRequestFrame`].
pub const TYPE_HIJACK_REQUEST: &str = "hijack_request";
/// Wire `type` of [`HijackReleaseFrame`].
pub const TYPE_HIJACK_RELEASE: &str = "hijack_release";
/// Wire `type` of [`HijackStepFrame`].
pub const TYPE_HIJACK_STEP: &str = "hijack_step";
/// Wire `type` of [`WorkerConnectedFrame`].
pub const TYPE_WORKER_CONNECTED: &str = "worker_connected";
/// Wire `type` of [`WorkerDisconnectedFrame`].
pub const TYPE_WORKER_DISCONNECTED: &str = "worker_disconnected";
/// Wire `type` of [`WorkerHelloFrame`].
pub const TYPE_WORKER_HELLO: &str = "worker_hello";
/// Wire `type` of [`HeartbeatFrame`].
pub const TYPE_HEARTBEAT: &str = "heartbeat";
/// Wire `type` of [`HeartbeatAckFrame`].
pub const TYPE_HEARTBEAT_ACK: &str = "heartbeat_ack";
/// Wire `type` of [`PingFrame`].
pub const TYPE_PING: &str = "ping";
/// Wire `type` of [`PongFrame`].
pub const TYPE_PONG: &str = "pong";
/// Wire `type` of [`HelloFrame`].
pub const TYPE_HELLO: &str = "hello";
/// Wire `type` of [`ResumeFrame`].
pub const TYPE_RESUME: &str = "resume";
/// Wire `type` of [`IdentityFrame`].
pub const TYPE_IDENTITY: &str = "identity";
/// Wire `type` of [`SessionTokenFrame`].
pub const TYPE_SESSION_TOKEN: &str = "session_token";
/// Wire `type` of [`ResumeOkFrame`].
pub const TYPE_RESUME_OK: &str = "resume_ok";
/// Wire `type` of [`ResumeFailedFrame`].
pub const TYPE_RESUME_FAILED: &str = "resume_failed";
/// Wire `type` of [`LinkPatternsFrame`].
pub const TYPE_LINK_PATTERNS: &str = "link_patterns";
/// Wire `type` of [`AnalysisFrame`].
pub const TYPE_ANALYSIS: &str = "analysis";
/// Wire `type` of [`ErrorFrame`].
pub const TYPE_ERROR: &str = "error";
/// Wire `type` of [`StatusFrame`].
pub const TYPE_STATUS: &str = "status";
/// Wire `type` of [`InputModeChangedFrame`].
pub const TYPE_INPUT_MODE_CHANGED: &str = "input_mode_changed";
/// Wire `type` of [`ApprovalPendingFrame`].
pub const TYPE_APPROVAL_PENDING: &str = "approval_pending";
/// Wire `type` of [`ApprovalResolvedFrame`].
pub const TYPE_APPROVAL_RESOLVED: &str = "approval_resolved";
/// Wire `type` of [`PresenceUpdateFrame`].
pub const TYPE_PRESENCE_UPDATE: &str = "presence_update";
/// Wire `type` of [`PresenceSyncFrame`].
pub const TYPE_PRESENCE_SYNC: &str = "presence_sync";
/// Wire `type` of [`PresenceLeaveFrame`].
pub const TYPE_PRESENCE_LEAVE: &str = "presence_leave";
/// Wire `type` of [`ControlTransferFrame`].
pub const TYPE_CONTROL_TRANSFER: &str = "control_transfer";

/// Default [`IdentityFrame::version`].
pub const IDENTITY_DEFAULT_VERSION: i64 = 1;
/// Default [`IdentityFrame::fingerprint`].
pub const IDENTITY_DEFAULT_FINGERPRINT: &str = "";
/// Default [`IdentityFrame::transport`].
pub const IDENTITY_DEFAULT_TRANSPORT: &str = "ssh";

/// Declares a frame struct with its `Default`, `Debug`, [`Frame`] and serde
/// impls.
///
/// `required` fields always serialise and give the value a missing key takes
/// on decode; `optional` fields are `Option`s omitted when `None`; a trailing
/// `extra` adds the map that holds unknown fields.
macro_rules! frame {
    (
        $(#[$meta:meta])*
        $name:ident = $tag:ident, $policy:ident {
            required { $( $(#[$rm:meta])* $rf:ident: $req_ty:ty = $rd:expr, )* }
            optional { $( $(#[$om:meta])* $of:ident: $opt_ty:ty, )* }
            $( $xf:ident )?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq)]
        pub struct $name {
            /// Wire discriminator; [`Default`] sets the right literal.
            pub r#type: String,
            $( $(#[$rm])* pub $rf: $req_ty, )*
            $( $(#[$om])* pub $of: Option<$opt_ty>, )*
            $(
                /// Unknown wire fields. A modelled field wins over a
                /// same-named entry here.
                pub $xf: Payload,
            )?
        }

        impl Default for $name {
            fn default() -> Self {
                Self {
                    r#type: $tag.to_owned(),
                    $( $rf: $rd, )*
                    $( $of: None, )*
                    $( $xf: Payload::new(), )?
                }
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                debug_frame(f, stringify!($name), self)
            }
        }

        impl Frame for $name {
            fn frame_type(&self) -> &'static str {
                $tag
            }

            fn current_type(&self) -> &str {
                &self.r#type
            }

            fn to_payload(&self) -> Result<Payload, FrameError> {
                let mut out = Payload::new();
                out.insert("type".to_owned(), self.r#type.as_str().into());
                $( write_field(&mut out, $tag, stringify!($rf), &self.$rf)?; )*
                $(
                    if let Some(value) = &self.$of {
                        write_field(&mut out, $tag, stringify!($of), value)?;
                    }
                )*
                $(
                    for (key, value) in &self.$xf {
                        if !out.contains_key(key) {
                            out.insert(key.clone(), value.clone());
                        }
                    }
                )?
                Ok(out)
            }

            fn from_payload(mut payload: Payload) -> Result<Self, FrameError> {
                let mut frame = Self::default();
                if let Some(value) = take_field(&mut payload, $tag, "type")? {
                    frame.r#type = value;
                }
                $(
                    if let Some(value) = take_field(&mut payload, $tag, stringify!($rf))? {
                        frame.$rf = value;
                    }
                )*
                $( frame.$of = take_field::<Option<$opt_ty>>(&mut payload, $tag, stringify!($of))?.flatten(); )*
                $( frame.$xf = std::mem::take(&mut payload); )?
                ExtraPolicy::$policy.check($tag, &payload)?;
                Ok(frame)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.to_payload().map_err(S::Error::custom)?.serialize(serializer)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::from_payload(Payload::deserialize(deserializer)?).map_err(D::Error::custom)
            }
        }
    };
}

/// One clickable-link pattern inside a [`LinkPatternsFrame`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkPatternEntry {
    /// JavaScript regex source.
    pub pattern: String,
    /// What a click does: `cmd`, `url`, `key` or `focus`.
    pub action: String,
    /// Stable identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Regex flags.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<String>,
    /// Clickable capture group: an integer or a group name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<Value>,
    /// Click payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    /// Hover tooltip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hover: Option<String>,
    /// Substring a line must contain, ignoring SGR codes, for the client to
    /// run the regex on it. Absent or empty means every line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_contains: Option<String>,
    /// CSS class for highlighted ranges.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
}

frame! {
    /// Raw terminal output from the worker to subscribers.
    TermFrame = TYPE_TERM, Forbid {
        required {
            /// Terminal text.
            data: String = String::new(),
        }
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Browser or operator input destined for the worker.
    InputFrame = TYPE_INPUT, Forbid {
        required {
            /// Terminal text.
            data: String = String::new(),
        }
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Browser request for a fresh screen snapshot.
    SnapshotReqFrame = TYPE_SNAPSHOT_REQ, Forbid {
        required {}
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Full-screen snapshot from the worker.
    SnapshotFrame = TYPE_SNAPSHOT, Forbid {
        required {
            /// Screen text.
            screen: String = String::new(),
        }
        optional {
            /// Cursor position, keyed `x` and `y`.
            cursor: BTreeMap<String, i64>,
            /// Screen width.
            cols: i64,
            /// Screen height.
            rows: i64,
            /// Hash of the screen text.
            screen_hash: String,
            /// Whether the cursor sits after the last visible character.
            cursor_at_end: bool,
            /// Whether the cursor line ends in a space.
            has_trailing_space: bool,
            /// Detected prompt, if any.
            prompt_detected: Payload,
            /// Bounded rolling tail of raw decoded output, escapes intact, so a
            /// consumer can recover content that scrolled off the viewport.
            raw_tail: String,
            /// Unix timestamp in seconds.
            ts: f64,
            /// Reads the worker's session loop has ingested. With `bytes_read`, tells
            /// "no bytes arrived" apart from "the emulator never reflected them". A
            /// worker predating the counters omits both.
            chunks_read: i64,
            /// Bytes the worker's session loop has ingested.
            bytes_read: i64,
        }
    }
}

frame! {
    /// Server instruction to the worker: pause, resume or step.
    ControlFrame = TYPE_CONTROL, Forbid {
        required {
            /// `pause`, `resume` or `step`.
            action: String = String::new(),
        }
        optional {
            /// Lease owner.
            owner: String,
            /// Lease duration in seconds.
            lease_s: f64,
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Broadcast of the current lease state.
    HijackStateFrame = TYPE_HIJACK_STATE, Forbid {
        required {
            /// Whether a hijack lease is held.
            hijacked: bool = false,
        }
        optional {
            /// Lease owner.
            owner: String,
            /// Lease expiry as a Unix timestamp.
            lease_expires_at: f64,
            /// Worker input mode.
            input_mode: String,
        }
    }
}

frame! {
    /// Browser request to acquire the hijack lease.
    HijackRequestFrame = TYPE_HIJACK_REQUEST, Forbid {
        required {}
        optional {
            /// Session token.
            token: String,
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Browser request to release the hijack lease.
    HijackReleaseFrame = TYPE_HIJACK_RELEASE, Forbid {
        required {}
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Browser request for a single step.
    HijackStepFrame = TYPE_HIJACK_STEP, Forbid {
        required {}
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// A worker connected to the hub.
    WorkerConnectedFrame = TYPE_WORKER_CONNECTED, Forbid {
        required {
            /// Worker identifier.
            worker_id: String = String::new(),
        }
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// A worker disconnected from the hub.
    WorkerDisconnectedFrame = TYPE_WORKER_DISCONNECTED, Forbid {
        required {
            /// Worker identifier.
            worker_id: String = String::new(),
        }
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Worker hello carrying its input mode.
    WorkerHelloFrame = TYPE_WORKER_HELLO, Forbid {
        required {}
        optional {
            /// Worker input mode.
            mode: String,
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Browser keepalive.
    HeartbeatFrame = TYPE_HEARTBEAT, Forbid {
        required {}
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Reply to a browser heartbeat; refreshes the lease.
    HeartbeatAckFrame = TYPE_HEARTBEAT_ACK, Forbid {
        required {
            /// Lease expiry as a Unix timestamp.
            lease_expires_at: f64 = 0.0,
        }
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Liveness probe.
    PingFrame = TYPE_PING, Forbid {
        required {}
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Reply to a [`PingFrame`].
    PongFrame = TYPE_PONG, Forbid {
        required {}
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Server hello describing capabilities. Unknown fields are dropped.
    HelloFrame = TYPE_HELLO, Ignore {
        required {}
        optional {
            /// Worker identifier.
            worker_id: String,
            /// Whether this browser may take the lease.
            can_hijack: bool,
            /// Whether a hijack lease is held.
            hijacked: bool,
            /// Whether this browser holds the lease.
            hijacked_by_me: bool,
            /// Whether the worker is connected.
            worker_online: bool,
            /// Worker input mode.
            input_mode: String,
            /// Role granted to the browser.
            role: String,
            /// How hijack control is exercised.
            hijack_control: String,
            /// Whether single-stepping is supported.
            hijack_step_supported: bool,
            /// Free-form capability map.
            capabilities: Payload,
            /// Whether sessions can be resumed.
            resume_supported: bool,
            /// Whether MCP is supported.
            mcp_supported: bool,
            /// Whether VNC is supported.
            vnc_supported: bool,
            /// Token for resuming this session.
            resume_token: String,
            /// Whether this connection resumed a session.
            resumed: bool,
            /// Negotiated protocol version.
            protocol_version: i64,
            /// Version-range handshake. A server hello carries `selected`,
            /// `server_min` and `server_max`; a worker hello `min`, `max` and
            /// `preferred`.
            protocol: BTreeMap<String, i64>,
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Request to resume a previous session.
    ResumeFrame = TYPE_RESUME, Forbid {
        required {
            /// Session token.
            token: String = String::new(),
        }
        optional {
            /// Player identifier.
            player_id: i64,
        }
    }
}

frame! {
    /// Inline control-channel identity. Unknown fields are kept in `extra`.
    IdentityFrame = TYPE_IDENTITY, Allow {
        required {
            /// Identity protocol version.
            version: i64 = IDENTITY_DEFAULT_VERSION,
            /// Identity subject, e.g. `user:alice`.
            subject: String = String::new(),
            /// SSH key fingerprint.
            fingerprint: String = IDENTITY_DEFAULT_FINGERPRINT.to_owned(),
            /// Transport name.
            transport: String = IDENTITY_DEFAULT_TRANSPORT.to_owned(),
        }
        optional {
            /// Additional claims.
            claims: Payload,
            /// Hex HMAC-SHA256 over the canonical identity.
            signature: String,
        }
        extra
    }
}

frame! {
    /// Hands the browser a resumable session token.
    SessionTokenFrame = TYPE_SESSION_TOKEN, Forbid {
        required {
            /// Session token.
            token: String = String::new(),
        }
        optional {
            /// Player identifier.
            player_id: i64,
        }
    }
}

frame! {
    /// Acknowledges a successful resume.
    ResumeOkFrame = TYPE_RESUME_OK, Forbid {
        required {}
        optional {}
    }
}

frame! {
    /// Reports a failed resume.
    ResumeFailedFrame = TYPE_RESUME_FAILED, Forbid {
        required {}
        optional {
            /// Human-readable reason.
            reason: String,
        }
    }
}

frame! {
    /// Pushes the clickable-link pattern set to the browser.
    LinkPatternsFrame = TYPE_LINK_PATTERNS, Forbid {
        required {
            /// The full pattern set.
            patterns: Vec<LinkPatternEntry> = Vec::new(),
        }
        optional {}
    }
}

frame! {
    /// A formatted analysis plus its raw payload.
    AnalysisFrame = TYPE_ANALYSIS, Forbid {
        required {
            /// Formatted analysis text.
            formatted: String = String::new(),
        }
        optional {
            /// Raw analysis payload.
            raw: Value,
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// A bridge error. Protocol-mismatch frames also carry the version ranges.
    ErrorFrame = TYPE_ERROR, Forbid {
        required {
            /// Error message.
            message: String = String::new(),
        }
        optional {
            /// Human-readable reason.
            reason: String,
            /// Lowest protocol version the client speaks.
            client_min: i64,
            /// Highest protocol version the client speaks.
            client_max: i64,
            /// Lowest protocol version the server speaks.
            server_min: i64,
            /// Highest protocol version the server speaks.
            server_max: i64,
        }
    }
}

frame! {
    /// Worker status passthrough. Everything but `ts` is kept in `extra`.
    StatusFrame = TYPE_STATUS, Allow {
        required {}
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
        extra
    }
}

frame! {
    /// The worker's input mode changed.
    InputModeChangedFrame = TYPE_INPUT_MODE_CHANGED, Forbid {
        required {
            /// Worker input mode.
            input_mode: String = String::new(),
        }
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// A command awaits operator approval.
    ApprovalPendingFrame = TYPE_APPROVAL_PENDING, Forbid {
        required {
            /// Command awaiting approval.
            command: String = String::new(),
            /// Approval request identifier.
            request_id: String = String::new(),
            /// Expiry as a Unix timestamp.
            expires_at: f64 = 0.0,
        }
        optional {}
    }
}

frame! {
    /// Outcome of an approval request.
    ApprovalResolvedFrame = TYPE_APPROVAL_RESOLVED, Forbid {
        required {
            /// How the request was resolved.
            outcome: String = String::new(),
            /// Approval request identifier.
            request_id: String = String::new(),
        }
        optional {}
    }
}

frame! {
    /// Per-user presence update. Situational fields are kept in `extra`.
    PresenceUpdateFrame = TYPE_PRESENCE_UPDATE, Allow {
        required {}
        optional {
            /// User identifier.
            user_id: String,
        }
        extra
    }
}

frame! {
    /// Full presence roster, sent when a browser connects.
    PresenceSyncFrame = TYPE_PRESENCE_SYNC, Allow {
        required {}
        optional {
            /// Everyone present.
            users: Vec<Payload>,
            /// Presence configuration.
            config: Payload,
            /// User who currently has control.
            owner_id: String,
        }
        extra
    }
}

frame! {
    /// A user left the presence roster.
    PresenceLeaveFrame = TYPE_PRESENCE_LEAVE, Forbid {
        required {
            /// User identifier.
            user_id: String = String::new(),
        }
        optional {
            /// Unix timestamp in seconds.
            ts: f64,
        }
    }
}

frame! {
    /// Control passed from one user to another.
    ControlTransferFrame = TYPE_CONTROL_TRANSFER, Forbid {
        required {}
        optional {
            /// User giving up control.
            from_user_id: String,
            /// User receiving control.
            to_user_id: String,
            /// Human-readable reason.
            reason: String,
            /// Keys queued during the transfer.
            queued_keys: String,
        }
    }
}
