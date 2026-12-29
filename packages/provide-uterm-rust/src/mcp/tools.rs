// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tool table: every tool's name, role, description and parameters.
//!
//! Names, descriptions and defaults are the reference's, word for word;
//! `tests/mcp_reference.rs` holds them to its published list. The integer
//! ranges are the REST API's own, so what the server would refuse is refused
//! here with the argument's name.

use super::args::Kind::{self, Clamped, Integer, Number, Text, TextList};
use super::args::{Param, Presence};
use super::policy::Role;

const LEASE_S: Kind = Integer(1, 14_400);
const WAIT_MS: Kind = Integer(0, 10_000);
const TIMEOUT_MS: Kind = Integer(0, 30_000);
const POLL_MS: Kind = Integer(0, 5_000);
const EVENT_LIMIT: Kind = Integer(1, 2_000);
/// The server sets no bound of its own here.
const FANOUT_MS: Kind = Integer(0, 30_000);
const ANY_INTEGER: Kind = Integer(i64::MIN, i64::MAX);

/// Every tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    HijackBegin,
    HijackHeartbeat,
    HijackRead,
    HijackSend,
    HijackStep,
    HijackRelease,
    ServerHealth,
    SessionSetMode,
    WorkerInputMode,
    WorkerDisconnect,
    SessionList,
    SessionStatus,
    SessionRead,
    SessionConnect,
    SessionDisconnect,
    SessionCreate,
    SessionWatch,
    SessionSubscribe,
    FanoutGroupCreate,
    FanoutSend,
    SessionAnnotate,
    GuiHijackBegin,
    GuiHijackRelease,
    GuiScreenshot,
    GuiClick,
    GuiType,
    GuiKey,
    GuiDrag,
}

/// One tool as it is published.
#[derive(Debug)]
pub(super) struct ToolSpec {
    pub(super) tool: Tool,
    pub(super) name: &'static str,
    pub(super) role: Role,
    pub(super) description: &'static str,
    pub(super) params: &'static [Param],
}

/// The tool called `name`.
pub(super) fn find(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.name == name)
}

const fn required(name: &'static str, kind: Kind) -> Param {
    Param {
        name,
        kind,
        presence: Presence::Required,
    }
}

const fn nullable(name: &'static str, kind: Kind) -> Param {
    Param {
        name,
        kind,
        presence: Presence::Nullable,
    }
}

const fn text(name: &'static str, default: &'static str) -> Param {
    Param {
        name,
        kind: Text,
        presence: Presence::Text(default),
    }
}

const fn integer(name: &'static str, kind: Kind, default: i64) -> Param {
    Param {
        name,
        kind,
        presence: Presence::Integer(default),
    }
}

const fn number(name: &'static str, kind: Kind, default: f64) -> Param {
    Param {
        name,
        kind,
        presence: Presence::Number(default),
    }
}

const WORKER_ID: Param = required("worker_id", Text);
const HIJACK_ID: Param = required("hijack_id", Text);
const SESSION_ID: Param = required("session_id", Text);
const LEASE: Param = integer("lease_s", LEASE_S, 90);
const TAIL_LINES: Param = nullable("tail_lines", Clamped(0, i64::MAX));

/// The published tools, in the reference's order.
pub(super) const TOOLS: [ToolSpec; 28] = [
    ToolSpec {
        tool: Tool::HijackBegin,
        name: "hijack_begin",
        role: Role::Admin,
        description: "Acquire a lease-based hijack session for a running worker.",
        params: &[WORKER_ID, LEASE, text("owner", "operator")],
    },
    ToolSpec {
        tool: Tool::HijackHeartbeat,
        name: "hijack_heartbeat",
        role: Role::Admin,
        description: "Extend a hijack lease.",
        params: &[WORKER_ID, HIJACK_ID, LEASE],
    },
    ToolSpec {
        tool: Tool::HijackRead,
        name: "hijack_read",
        role: Role::Operator,
        description: r#"Read snapshot or events from an active hijack session.

Parameters
----------
mode:
    ``"snapshot"`` for current terminal state,
    ``"events"`` for event log.
output:
    ``"text"`` — plain text, ANSI stripped (default).
    ``"rendered"`` — visual grid with layout metadata.
    ``"raw"`` — full fidelity, ANSI intact.
wait_ms:
    Snapshot polling timeout (snapshot mode only).
after_seq:
    Return events after this sequence number (events mode only).
limit:
    Max events to return (events mode only).
tail_lines:
    When set, trim the screen text to the last N lines.
    Useful for reducing context when only recent output matters.
"#,
        params: &[WORKER_ID, HIJACK_ID, text("mode", "snapshot"), text("output", "text"), integer("wait_ms", WAIT_MS, 1500), integer("after_seq", Integer(0, i64::MAX), 0), integer("limit", EVENT_LIMIT, 200), TAIL_LINES],
    },
    ToolSpec {
        tool: Tool::HijackSend,
        name: "hijack_send",
        role: Role::Admin,
        description: "Send input to a hijacked worker, optionally guarded by prompt/regex.\n\n``success`` means the keys were typed. Keys that are held for approval or\nkept until the line is complete are not, and ``status`` and ``message``\nsay so.\n",
        params: &[WORKER_ID, HIJACK_ID, required("keys", Text), nullable("expect_prompt_id", Text), nullable("expect_regex", Text), integer("timeout_ms", TIMEOUT_MS, 2000), integer("poll_interval_ms", POLL_MS, 120)],
    },
    ToolSpec {
        tool: Tool::HijackStep,
        name: "hijack_step",
        role: Role::Admin,
        description: "Single-step a hijacked worker loop.",
        params: &[WORKER_ID, HIJACK_ID],
    },
    ToolSpec {
        tool: Tool::HijackRelease,
        name: "hijack_release",
        role: Role::Admin,
        description: "Release hijack session and resume worker automation.",
        params: &[WORKER_ID, HIJACK_ID],
    },
    ToolSpec {
        tool: Tool::ServerHealth,
        name: "server_health",
        role: Role::Viewer,
        description: "Health check the provide-uterm server.",
        params: &[],
    },
    ToolSpec {
        tool: Tool::SessionSetMode,
        name: "session_set_mode",
        role: Role::Operator,
        description: "Set session input mode (hijack/open).",
        params: &[SESSION_ID, required("mode", Text)],
    },
    ToolSpec {
        tool: Tool::WorkerInputMode,
        name: "worker_input_mode",
        role: Role::Admin,
        description: "Set worker input mode directly (hijack/open).",
        params: &[WORKER_ID, required("mode", Text)],
    },
    ToolSpec {
        tool: Tool::WorkerDisconnect,
        name: "worker_disconnect",
        role: Role::Admin,
        description: "Disconnect a worker WebSocket.",
        params: &[WORKER_ID],
    },
    ToolSpec {
        tool: Tool::SessionList,
        name: "session_list",
        role: Role::Viewer,
        description: "List all sessions with status.",
        params: &[],
    },
    ToolSpec {
        tool: Tool::SessionStatus,
        name: "session_status",
        role: Role::Viewer,
        description: "Get a single session's details.",
        params: &[SESSION_ID],
    },
    ToolSpec {
        tool: Tool::SessionRead,
        name: "session_read",
        role: Role::Viewer,
        description: r#"Get terminal snapshot for a session.

The snapshot's fields are the result's own, beside ``success``. A
session that has shown nothing yet has ``data`` null instead.

Parameters
----------
output:
    ``"text"`` — plain text, ANSI stripped (default).
    ``"rendered"`` — visual grid with layout metadata.
    ``"raw"`` — full fidelity, ANSI intact.
tail_lines:
    When set, trim the screen text to the last N lines.
"#,
        params: &[SESSION_ID, text("output", "text"), TAIL_LINES],
    },
    ToolSpec {
        tool: Tool::SessionConnect,
        name: "session_connect",
        role: Role::Operator,
        description: "Start/connect a session.",
        params: &[SESSION_ID],
    },
    ToolSpec {
        tool: Tool::SessionDisconnect,
        name: "session_disconnect",
        role: Role::Operator,
        description: "Stop/disconnect a session.",
        params: &[SESSION_ID],
    },
    ToolSpec {
        tool: Tool::SessionCreate,
        name: "session_create",
        role: Role::Admin,
        description: "Create an ephemeral session via quick-connect.",
        params: &[required("connector_type", Text), nullable("display_name", Text), nullable("host", Text), nullable("port", ANY_INTEGER), nullable("url", Text), nullable("username", Text), nullable("password", Text), nullable("input_mode", Text)],
    },
    ToolSpec {
        tool: Tool::SessionWatch,
        name: "session_watch",
        role: Role::Viewer,
        description: r#"Watch a session for events in real time.

Subscribes to the session event stream and returns events as they arrive.
When the server's EventBus is not configured, returns recent events from
the ring buffer instead (graceful fallback).

Parameters
----------
event_types:
    Comma-separated list of event types to filter on
    (e.g. ``"snapshot,input_send"``).  Omit to receive all types.
pattern:
    Regex applied to ``snapshot`` event ``data.screen`` text.
    Only matching snapshots are returned.
timeout_s:
    How long to wait for events before returning (clamped to 30 s).
max_events:
    Maximum events to collect before returning early (clamped to
    1-50).
"#,
        params: &[SESSION_ID, nullable("event_types", Text), nullable("pattern", Text), number("timeout_s", Number(0.1, 30.0), 10.0), integer("max_events", Clamped(1, 50), 50)],
    },
    ToolSpec {
        tool: Tool::SessionSubscribe,
        name: "session_subscribe",
        role: Role::Viewer,
        description: r#"Session subscription for agent loops.

Like ``session_watch``, but it waits as long and collects as much as
the server allows by default, and says whether *pattern* fired — for
example, to wait for a shell prompt before sending the next command.
Call it again to keep waiting.

Returns when *max_events* events have been collected, the *pattern*
fires at least once, or *duration_s* elapses — whichever comes first.

Parameters
----------
event_types:
    Comma-separated list of event types to filter on
    (e.g. ``"snapshot"``).  Omit to receive all types.
pattern:
    Regex applied to ``snapshot`` event ``data.screen`` text.
    Only matching snapshots are returned.  When this fires,
    ``matched_pattern`` will be ``True`` in the response.
duration_s:
    How long to subscribe before returning (clamped to 1-30 s).
max_events:
    Maximum events to collect before returning early (clamped to
    1-200).
"#,
        params: &[SESSION_ID, nullable("event_types", Text), nullable("pattern", Text), number("duration_s", Number(1.0, 30.0), 30.0), integer("max_events", Clamped(1, 200), 200)],
    },
    ToolSpec {
        tool: Tool::FanoutGroupCreate,
        name: "fanout_group_create",
        role: Role::Operator,
        description: "Create a fan-out group to broadcast input to multiple sessions simultaneously.",
        params: &[required("session_ids", TextList), text("name", "fleet"), text("mode", "parallel")],
    },
    ToolSpec {
        tool: Tool::FanoutSend,
        name: "fanout_send",
        role: Role::Admin,
        description: "Broadcast input to all sessions in a fan-out group and return per-session results with divergence detection.",
        params: &[required("group_id", Text), required("data", Text), integer("quiesce_ms", FANOUT_MS, 500), integer("max_response_ms", FANOUT_MS, 10_000)],
    },
    ToolSpec {
        tool: Tool::SessionAnnotate,
        name: "session_annotate",
        role: Role::Operator,
        description: "Add an annotation to a session's recording timeline. Use this to mark important moments.",
        params: &[SESSION_ID, required("label", Text), text("description", ""), text("severity", "info")],
    },
    ToolSpec {
        tool: Tool::GuiHijackBegin,
        name: "gui_hijack_begin",
        role: Role::Admin,
        description: "Acquire a lease-based hijack session for GUI interactions.",
        params: &[WORKER_ID, LEASE, text("owner", "operator")],
    },
    ToolSpec {
        tool: Tool::GuiHijackRelease,
        name: "gui_hijack_release",
        role: Role::Admin,
        description: "Release GUI hijack session.",
        params: &[WORKER_ID, HIJACK_ID],
    },
    ToolSpec {
        tool: Tool::GuiScreenshot,
        name: "gui_screenshot",
        role: Role::Operator,
        description: "Take a screenshot of the GUI.",
        params: &[WORKER_ID, HIJACK_ID],
    },
    ToolSpec {
        tool: Tool::GuiClick,
        name: "gui_click",
        role: Role::Admin,
        description: "Click on the GUI.",
        params: &[WORKER_ID, HIJACK_ID, required("x", ANY_INTEGER), required("y", ANY_INTEGER), text("button", "left")],
    },
    ToolSpec {
        tool: Tool::GuiType,
        name: "gui_type",
        role: Role::Admin,
        description: "Type text on the GUI.",
        params: &[WORKER_ID, HIJACK_ID, required("text", Text)],
    },
    ToolSpec {
        tool: Tool::GuiKey,
        name: "gui_key",
        role: Role::Operator,
        description: "Send GUI key event.",
        params: &[WORKER_ID, HIJACK_ID, required("key_name", Text)],
    },
    ToolSpec {
        tool: Tool::GuiDrag,
        name: "gui_drag",
        role: Role::Operator,
        description: "Send GUI drag event.",
        params: &[WORKER_ID, HIJACK_ID, required("start_x", ANY_INTEGER), required("start_y", ANY_INTEGER), required("end_x", ANY_INTEGER), required("end_y", ANY_INTEGER)],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The table is built from these while compiling. A mix-up here would
    /// change what a tool publishes for a parameter it leaves out.
    #[test]
    fn a_parameter_is_what_its_helper_says() {
        let param = required("a", Text);
        assert!(matches!(param.kind, Text) && matches!(param.presence, Presence::Required));
        let param = nullable("b", LEASE_S);
        assert!(matches!(param.kind, Integer(1, 14_400)));
        assert!(matches!(param.presence, Presence::Nullable));
        let param = text("c", "fallback");
        assert!(matches!(param.kind, Text));
        assert!(matches!(param.presence, Presence::Text("fallback")));
        let param = integer("d", WAIT_MS, 7);
        assert!(matches!(param.kind, Integer(0, 10_000)));
        assert!(matches!(param.presence, Presence::Integer(7)));
        let param = number("e", Number(0.0, 9.0), 2.5);
        assert!(matches!(param.kind, Number(..)));
        assert!(matches!(param.presence, Presence::Number(n) if n.to_bits() == 2.5_f64.to_bits()));
        assert_eq!(param.name, "e");
    }
}
