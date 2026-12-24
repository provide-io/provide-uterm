// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Frame encoding, decoding and discriminator dispatch.

use std::any::Any;
use std::fmt;

use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use thiserror::Error;

use super::schema::{
    AnalysisFrame, ApprovalPendingFrame, ApprovalResolvedFrame, ControlFrame, ControlTransferFrame,
    ErrorFrame, HeartbeatAckFrame, HeartbeatFrame, HelloFrame, HijackReleaseFrame,
    HijackRequestFrame, HijackStateFrame, HijackStepFrame, IdentityFrame, InputFrame,
    InputModeChangedFrame, LinkPatternsFrame, PingFrame, PongFrame, PresenceLeaveFrame,
    PresenceSyncFrame, PresenceUpdateFrame, ResumeFailedFrame, ResumeFrame, ResumeOkFrame,
    SessionTokenFrame, SnapshotFrame, SnapshotReqFrame, StatusFrame, TermFrame,
    WorkerConnectedFrame, WorkerDisconnectedFrame, WorkerHelloFrame, TYPE_ANALYSIS,
    TYPE_APPROVAL_PENDING, TYPE_APPROVAL_RESOLVED, TYPE_CONTROL, TYPE_CONTROL_TRANSFER, TYPE_ERROR,
    TYPE_HEARTBEAT, TYPE_HEARTBEAT_ACK, TYPE_HELLO, TYPE_HIJACK_RELEASE, TYPE_HIJACK_REQUEST,
    TYPE_HIJACK_STATE, TYPE_HIJACK_STEP, TYPE_IDENTITY, TYPE_INPUT, TYPE_INPUT_MODE_CHANGED,
    TYPE_LINK_PATTERNS, TYPE_PING, TYPE_PONG, TYPE_PRESENCE_LEAVE, TYPE_PRESENCE_SYNC,
    TYPE_PRESENCE_UPDATE, TYPE_RESUME, TYPE_RESUME_FAILED, TYPE_RESUME_OK, TYPE_SESSION_TOKEN,
    TYPE_SNAPSHOT, TYPE_SNAPSHOT_REQ, TYPE_STATUS, TYPE_TERM, TYPE_WORKER_CONNECTED,
    TYPE_WORKER_DISCONNECTED, TYPE_WORKER_HELLO,
};
use super::Payload;
use crate::pycompat::{dumps_map, loads, DumpsOptions};

/// A frame that could not be encoded or decoded.
#[derive(Debug, Error)]
pub enum FrameError {
    /// The input is not valid JSON.
    #[error("frames: invalid frame JSON: {0}")]
    InvalidJson(#[source] serde_json::Error),
    /// The input is JSON but not an object.
    #[error("frames: frame must be a JSON object")]
    NotAnObject,
    /// The `type` discriminator is missing or names no known frame.
    #[error("frames: unknown frame type {0:?}")]
    UnknownType(String),
    /// A field the frame's model does not allow.
    #[error("frames: {frame}: unknown field {field:?}")]
    UnknownField {
        /// Wire type of the frame.
        frame: &'static str,
        /// The offending key.
        field: String,
    },
    /// A field holding a value of the wrong type.
    #[error("frames: {frame}: field {field:?}: {source}")]
    Field {
        /// Wire type of the frame.
        frame: &'static str,
        /// The offending key.
        field: &'static str,
        /// The underlying conversion error.
        source: serde_json::Error,
    },
    /// A NaN or infinite number, which JSON cannot carry.
    #[error("frames: {frame}: field {field:?} is not a finite number")]
    NotFinite {
        /// Wire type of the frame.
        frame: &'static str,
        /// The offending key.
        field: &'static str,
    },
    /// The struct's `type` field does not hold its wire literal.
    #[error("frames: frame has type {got:?}, want literal {want:?}")]
    TypeMismatch {
        /// Value found in the struct.
        got: String,
        /// The literal the struct stands for.
        want: &'static str,
    },
}

/// Implemented by every frame struct.
pub trait Frame {
    /// The wire `type` literal this struct stands for — not the value its
    /// `type` field currently holds.
    fn frame_type(&self) -> &'static str;

    /// The value of the struct's `type` field.
    fn current_type(&self) -> &str;

    /// The frame as a payload for
    /// [`encode_control_frame`](crate::controlchannel::encode_control_frame),
    /// without checking the `type` field.
    ///
    /// # Errors
    ///
    /// When a field cannot be represented as JSON.
    fn to_payload(&self) -> Result<Payload, FrameError>;

    /// Reads the frame from a decoded payload, applying the model's
    /// unknown-field policy.
    ///
    /// # Errors
    ///
    /// On a field of the wrong type, or one the model does not allow.
    fn from_payload(payload: Payload) -> Result<Self, FrameError>
    where
        Self: Sized;
}

/// What a model does with fields it does not declare.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtraPolicy {
    Forbid,
    Ignore,
    /// Unknown fields have already been moved into `extra`.
    Allow,
}

impl ExtraPolicy {
    pub(super) fn check(self, frame: &'static str, leftover: &Payload) -> Result<(), FrameError> {
        match leftover.keys().next() {
            Some(field) if self == Self::Forbid => Err(FrameError::UnknownField {
                frame,
                field: field.clone(),
            }),
            _ => Ok(()),
        }
    }
}

/// Inserts `field`, dropping a null: only an untyped field set to JSON null
/// can produce one, and it means the same as absent.
pub(super) fn write_field<T: Serialize + Any>(
    out: &mut Payload,
    frame: &'static str,
    field: &'static str,
    value: &T,
) -> Result<(), FrameError> {
    // serde_json would write NaN and the infinities as null.
    let float = (value as &dyn Any).downcast_ref::<f64>();
    if float.is_some_and(|f| !f.is_finite()) {
        return Err(FrameError::NotFinite { frame, field });
    }
    let value = serde_json::to_value(value).map_err(|source| FrameError::Field {
        frame,
        field,
        source,
    })?;
    if !value.is_null() {
        out.insert(field.to_owned(), value);
    }
    Ok(())
}

/// Moves `field` out of `payload`; `None` when it is absent.
pub(super) fn take_field<T: DeserializeOwned>(
    payload: &mut Payload,
    frame: &'static str,
    field: &'static str,
) -> Result<Option<T>, FrameError> {
    payload
        .shift_remove(field)
        .map(serde_json::from_value)
        .transpose()
        .map_err(|source| FrameError::Field {
            frame,
            field,
            source,
        })
}

/// Fields that grant or prove access and must not reach a log.
const SECRET_FIELDS: [&str; 3] = ["token", "resume_token", "signature"];

/// `Debug` body shared by every frame: its payload, with secrets redacted.
pub(super) fn debug_frame(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    frame: &dyn Frame,
) -> fmt::Result {
    let mut out = f.debug_struct(name);
    let Ok(payload) = frame.to_payload() else {
        return out.finish_non_exhaustive();
    };
    for (key, value) in payload {
        if SECRET_FIELDS.contains(&key.as_str()) {
            out.field(&key, &format_args!("<redacted>"));
        } else {
            out.field(&key, &value);
        }
    }
    out.finish()
}

macro_rules! any_frame {
    ($( $variant:ident($name:ident) = $tag:ident, )*) => {
        /// Any decoded frame: the discriminated union over `type`.
        #[derive(Debug, Clone, PartialEq)]
        pub enum AnyFrame {
            $(
                #[doc = concat!("A [`", stringify!($name), "`].")]
                $variant($name),
            )*
        }

        impl AnyFrame {
            /// The contained frame.
            #[must_use]
            pub fn as_frame(&self) -> &dyn Frame {
                match self {
                    $( Self::$variant(frame) => frame, )*
                }
            }

            /// Dispatches a decoded payload on its `type`.
            ///
            /// # Errors
            ///
            /// When the type is unknown or the payload does not fit its model.
            pub fn from_payload(payload: Payload) -> Result<Self, FrameError> {
                match payload.get("type").and_then(Value::as_str) {
                    $( Some($tag) => $name::from_payload(payload).map(Self::$variant), )*
                    _ => Err(FrameError::UnknownType(match payload.get("type") {
                        None => String::new(),
                        Some(Value::String(other)) => other.clone(),
                        Some(other) => other.to_string(),
                    })),
                }
            }
        }

        $(
            impl From<$name> for AnyFrame {
                fn from(frame: $name) -> Self {
                    Self::$variant(frame)
                }
            }
        )*

        #[cfg(test)]
        pub(super) const ALL_TYPES: &[&str] = &[$( $tag ),*];
    };
}

any_frame! {
    Term(TermFrame) = TYPE_TERM,
    Input(InputFrame) = TYPE_INPUT,
    SnapshotReq(SnapshotReqFrame) = TYPE_SNAPSHOT_REQ,
    Snapshot(SnapshotFrame) = TYPE_SNAPSHOT,
    Control(ControlFrame) = TYPE_CONTROL,
    HijackState(HijackStateFrame) = TYPE_HIJACK_STATE,
    HijackRequest(HijackRequestFrame) = TYPE_HIJACK_REQUEST,
    HijackRelease(HijackReleaseFrame) = TYPE_HIJACK_RELEASE,
    HijackStep(HijackStepFrame) = TYPE_HIJACK_STEP,
    WorkerConnected(WorkerConnectedFrame) = TYPE_WORKER_CONNECTED,
    WorkerDisconnected(WorkerDisconnectedFrame) = TYPE_WORKER_DISCONNECTED,
    WorkerHello(WorkerHelloFrame) = TYPE_WORKER_HELLO,
    Heartbeat(HeartbeatFrame) = TYPE_HEARTBEAT,
    HeartbeatAck(HeartbeatAckFrame) = TYPE_HEARTBEAT_ACK,
    Ping(PingFrame) = TYPE_PING,
    Pong(PongFrame) = TYPE_PONG,
    Hello(HelloFrame) = TYPE_HELLO,
    Resume(ResumeFrame) = TYPE_RESUME,
    Identity(IdentityFrame) = TYPE_IDENTITY,
    SessionToken(SessionTokenFrame) = TYPE_SESSION_TOKEN,
    ResumeOk(ResumeOkFrame) = TYPE_RESUME_OK,
    ResumeFailed(ResumeFailedFrame) = TYPE_RESUME_FAILED,
    LinkPatterns(LinkPatternsFrame) = TYPE_LINK_PATTERNS,
    Analysis(AnalysisFrame) = TYPE_ANALYSIS,
    Error(ErrorFrame) = TYPE_ERROR,
    Status(StatusFrame) = TYPE_STATUS,
    InputModeChanged(InputModeChangedFrame) = TYPE_INPUT_MODE_CHANGED,
    ApprovalPending(ApprovalPendingFrame) = TYPE_APPROVAL_PENDING,
    ApprovalResolved(ApprovalResolvedFrame) = TYPE_APPROVAL_RESOLVED,
    PresenceUpdate(PresenceUpdateFrame) = TYPE_PRESENCE_UPDATE,
    PresenceSync(PresenceSyncFrame) = TYPE_PRESENCE_SYNC,
    PresenceLeave(PresenceLeaveFrame) = TYPE_PRESENCE_LEAVE,
    ControlTransfer(ControlTransferFrame) = TYPE_CONTROL_TRANSFER,
}

/// Parses a wire JSON frame, dispatching on `type`.
///
/// Invalid UTF-8 is replaced with U+FFFD, as Go's decoder does.
///
/// # Errors
///
/// When the input is not a JSON object, names an unknown type, or does not
/// fit that type's model.
pub fn decode_frame(data: &[u8]) -> Result<AnyFrame, FrameError> {
    match loads(&String::from_utf8_lossy(data)).map_err(FrameError::InvalidJson)? {
        Value::Object(payload) => AnyFrame::from_payload(payload),
        _ => Err(FrameError::NotAnObject),
    }
}

/// Serialises a frame to wire JSON, in the same compact form control frames
/// carry.
///
/// # Errors
///
/// When the `type` field does not hold the frame's wire literal, or a field
/// cannot be represented as JSON.
pub fn encode_frame(frame: &dyn Frame) -> Result<String, FrameError> {
    if frame.current_type() != frame.frame_type() {
        return Err(FrameError::TypeMismatch {
            got: frame.current_type().to_owned(),
            want: frame.frame_type(),
        });
    }
    Ok(dumps_map(&frame.to_payload()?, &DumpsOptions::WIRE))
}
