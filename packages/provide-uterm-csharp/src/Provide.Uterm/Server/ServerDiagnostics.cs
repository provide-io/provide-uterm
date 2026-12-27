//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Server;

/// <summary>Translate the hub's extensible callbacks into a bounded set of SDK events.</summary>
internal static class ServerDiagnostics
{
    // Callback text may contain URLs, exception messages, addresses and terminal identities.
    // Keep only known producer names, including for callbacks with no trailing fields.
    private static readonly HashSet<string> Categories =
    [
        "api_key_auth_failed", "approval_replay_dropped", "approval_resolved", "browser_outbox_ended",
        "capture_state_dir_ignored", "capture_state_file_ignored", "capture_state_keys_ignored",
        "capture_state_write_failed", "control_plane_reap", "control_plane_reap_error",
        "gateway_login_refused", "gateway_recheck_failed", "header_auth_rejected_untrusted_source",
        "hosted_session_ended", "hosted_session_runtime_failed", "hosted_session_runtime_permanent_failure",
        "intercept_input_failed", "jwt_auth_failed", "output_policy_unavailable", "pam_capture_adopt",
        "pam_capture_adopt_skipped", "pam_capture_open_failed", "pam_capture_owner_hook_failed",
        "pam_event", "pam_login_refused", "pam_notify_listener_failed", "pam_notify_peer_refused",
        "pam_notify_handler_failed", "pam_relay_forward_failed", "pam_tunnel_ended",
        "pam_tunnel_slow", "pam_tunnel_start_failed", "park_for_approval_failed",
        "recording_retention_sweep", "recording_retention_sweep_error", "resolve_browser_role_timeout",
        "resume_failed", "resume_token_not_kept", "snapshot_wait_timeout", "ssh_connector",
        "ssh_connector_no_known_hosts", "ssh_connector_peer_blocked", "ssh_keys_sign_in_failed",
        "startup_backlog_too_long", "startup_frame_flush_failed", "telnet_connector",
        "telnet_connector_peer_blocked", "tunnel_bad_http_frame", "tunnel_bad_snapshot",
        "webhook_auth_failed", "webhook_auto_unregistered", "webhook_delivery_blocked",
        "webhook_delivery_error", "webhook_delivery_failed", "webhook_delivery_giving_up",
        "webhook_delivery_loop_failed", "webhook_output_policy_failed", "websocket_connector",
        "websocket_connector_peer_blocked", "withdrawal_ended", "withdrawal_interrupted",
        "withdrawal_no_answer", "worker_hello_invalid_mode", "worker_hello_mode_blocked",
        "worker_hello_protocol_mismatch", "worker_not_told", "worker_replaced_before_registration",
        "ws_browser_bad_stream", "ws_browser_idle_timeout", "ws_browser_rate_limited",
        "ws_browser_resume_detach_wait_timeout", "ws_worker_bad_stream", "ws_worker_frame_invalid_drop",
        "ws_worker_frame_invalid_reject", "ws_worker_refusal_unsent",
    ];

    internal static string Category(string message)
    {
        var end = message.IndexOf(' ');
        var name = end < 0 ? message : message[..end];
        return Categories.Contains(name) ? name : "server_diagnostic";
    }

    internal static void Event(Provide.Telemetry.Logger logger, string name, IReadOnlyDictionary<string, object?>? metadata)
    {
        var fields = new Dictionary<string, object?>();
        if (metadata?.GetValueOrDefault("status") is int status and >= 100 and <= 599)
            fields["status"] = status;
        if (metadata?.GetValueOrDefault("limit_type") is string limit && limit is "rest_acquire" or "rest_send" or "rest_step")
            fields["limit_type"] = limit;
        if (metadata?.GetValueOrDefault("hijack_type") is string kind && kind is "dashboard" or "rest")
            fields["hijack_type"] = kind;
        if (metadata?.GetValueOrDefault("session_type") is "browser")
            fields["session_type"] = "browser";

        logger.Info(name is "auth.denied" or "rate_limit.triggered" or "session.registered" or "session.disconnected"
            or "hijack.acquired" or "hijack.released" or "hijack.expired" ? name : "hub_event", fields);
    }
}
