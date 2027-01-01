//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Defaults;
using Tomlyn.Model;
using static Provide.Uterm.ServerConfig.SettingKind;

namespace Provide.Uterm.ServerConfig;

/// <summary>A table of the file.</summary>
/// <param name="Model">The model that validates it in the reference.</param>
/// <param name="Settings">Its keys.</param>
/// <param name="Many">Whether it is a list of such tables.</param>
/// <param name="Rule">What its settings have to agree on, refused by an exception.</param>
internal sealed record SettingSection(
    string Model, IReadOnlyDictionary<string, Setting> Settings, bool Many = false, Action<TomlTable>? Rule = null);

/// <summary>
/// Every setting of the reference's configuration, and what this server does with it.
/// One server.toml is meant for any port, so what this one does not serve is known,
/// checked as the reference checks it, and then refused or warned about: no setting
/// is taken and quietly ignored. Names, kinds and defaults are held to the recorded
/// schema by a test.
/// </summary>
internal static class SettingTable
{
    /// <summary>
    /// The section whose unknown keys are no mistake: they are its connector's, which
    /// the reference folds into <c>connector_config</c>.
    /// </summary>
    public const string Sessions = "sessions";

    private const string NoRegistry = "it announces itself to no registry";
    private const string NoAudit = "it audits nobody's behavior";
    private const string NoTelemetry = "it sends no telemetry to a webhook";
    private const string NoWebhookStore = "it does not serve recording.store_type='webhook'";
    private const string WrittenAtOnce = "it writes every event at once";

    public static readonly IReadOnlyDictionary<string, SettingSection> Sections = new Dictionary<string, SettingSection>(StringComparer.Ordinal)
    {
        ["server"] = new("ServerBindConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["host"] = Applied(Text),
            ["port"] = Applied(Whole),
            ["public_base_url"] = Applied(Text),
            ["title"] = Applied(Text),
            ["node_id"] = Warned(Text, NoRegistry, "default"),
            ["allowed_origins"] = Applied(Texts),
            ["max_sessions"] = Applied(Whole),
        }),
        ["auth"] = new("AuthConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["mode"] = Applied(Text),
            ["principal_header"] = Applied(Text),
            ["role_header"] = Applied(Text),
            ["tenant_header"] = Applied(Text),
            ["principal_cookie"] = Applied(Text),
            ["role_cookie"] = Applied(Text),
            ["tenant_cookie"] = Applied(Text),
            ["surface_cookie"] = Applied(Text),
            ["token_cookie"] = Applied(Text),
            ["jwt_issuer"] = Applied(Text),
            ["jwt_audience"] = Applied(Text),
            ["jwt_jwks_url"] = Applied(Text),
            ["jwt_public_key_pem"] = Applied(Text),
            ["jwt_algorithms"] = Applied(Texts),
            ["clock_skew_seconds"] = Applied(Whole),
            ["jwt_roles_claim"] = Applied(Text),
            ["jwt_scopes_claim"] = Applied(Text),
            ["jwt_tenant_claim"] = Applied(Text),
            ["worker_bearer_token"] = Applied(Text),
            ["api_keys_enabled"] = Applied(Flag),
            ["header_mode_acknowledged"] = Applied(Flag),
            ["require_jwt_in_production"] = Applied(Flag),
            ["trusted_proxy_ips"] = Applied(Texts),
            ["jwt_default_role"] = Applied(Text),
            ["cf_access_team_domain"] = Applied(Text),
            ["identity_provider"] = Applied(Choice("local", "webhook")),
            ["delegate_roles"] = Refused(Flag, "it always takes a caller's roles as the identity provider names them", true),
            ["webhook_idp_url"] = Applied(Text),
            ["webhook_idp_secret"] = Applied(Text),
            ["webhook_idp_timeout_s"] = Applied(Number),
            ["webhook_idp_require_signed_response"] = Applied(Flag),
            ["webhook_idp_require_response_nonce"] = Applied(Flag),
            ["webhook_idp_forward_headers"] = Applied(Texts),
            ["webhook_idp_forward_cookies"] = Applied(Texts),
            ["allow_adhoc_browser_observers"] = Applied(Flag),
            ["gateways"] = Applied(Gateways),
            ["ssh_key_max_idle_days"] = Applied(Whole) with { Check = GatewayRules.KeyIdleDays },
        }),
        ["control_plane"] = new("ControlPlaneConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["backend"] = Applied(Choice("memory", "sqlite")),
            ["database_url"] = Applied(Text),
            // How often the audit head is kept and old rows are deleted.
            ["reap_interval_s"] = Applied(Whole)
                with { Check = v => (long)v > 0 ? null : $"control_plane.reap_interval_s must be > 0, got: {v}" },
            ["reap_retention_s"] = Applied(Whole)
                with { Check = v => (long)v >= 0 ? null : $"control_plane.reap_retention_s must be >= 0 (0 = reap as soon as past expiry), got: {v}" },
        }, Rule: DatabaseUrl),
        ["ui"] = new("UiConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["app_path"] = Applied(Text),
            ["assets_path"] = Applied(Text),
            ["xterm_cdn"] = Applied(Text),
            ["fitaddon_cdn"] = Applied(Text),
            ["fonts_cdn"] = Applied(Text),
            ["xterm_cdn_integrity"] = Applied(Text),
            ["fitaddon_cdn_integrity"] = Applied(Text),
        }),
        ["recording"] = new("RecordingConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["enabled_by_default"] = Applied(Flag),
            ["directory"] = Applied(PathText),
            ["max_bytes"] = Applied(Whole) with { Check = v => (long)v >= 0 ? null : $"recording.max_bytes must be >= 0 (0 = unlimited), got: {v}" },
            ["retention_s"] = Applied(Whole)
                with { Check = v => (long)v >= 0 ? null : $"recording.retention_s must be >= 0 (0 = keep indefinitely), got: {v}" },
            ["control_channel_mode"] = Applied(Choice("exclude", "wire")),
            ["redact_sensitive"] = Applied(Flag),
            ["store_type"] = Refused(Choice("local", "memory", "null", "webhook"), "it sends recordings to no webhook", "local")
                with { Serves = ["local", "memory", "null"] },
            ["webhook_url"] = Warned(Text, NoWebhookStore),
            ["webhook_secret"] = Warned(Text, NoWebhookStore),
            ["webhook_timeout_s"] = Warned(Number, NoWebhookStore, 2.0),
            ["flush_interval_s"] = Warned(Number, WrittenAtOnce, 5.0),
            ["flush_batch_size"] = Warned(Whole, WrittenAtOnce, 100L),
            ["screen_interval_s"] = Refused(Number, "it records the screens a session sends and samples none in between", 0.0)
                with { Check = ScreenInterval },
        }, Rule: RecordingUrl),
        ["profiles"] = new("ProfileStoreConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["directory"] = Applied(PathText),
        }),
        ["security"] = new("SecurityConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["mode"] = Applied(Choice("strict", "dev")),
            ["dev_mode_acknowledged"] = Applied(Flag),
            ["csp"] = Applied(Text),
            ["hsts"] = Applied(Text),
            ["x_frame_options"] = Applied(Text),
            ["x_content_type_options"] = Applied(Text),
            ["referrer_policy"] = Applied(Text),
            ["permissions_policy"] = Applied(Text),
            ["block_private_connector_targets"] = Applied(Flag),
            ["ushell_block_private_addresses"] = Applied(Flag),
            ["default_session_visibility"] = Applied(Choice("public", "operator", "private")),
            ["egress_proxy_url"] = Applied(Text),
        }),
        ["tunnel"] = new("TunnelConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["token_ttl_s"] = Applied(Whole) with { Check = v => (long)v >= 60 ? null : $"tunnel.token_ttl_s must be >= 60, got: {v}" },
            ["token_transport"] = Warned(Choice("query", "cookie", "both"), "a link's token is always taken once, for a cookie", "cookie"),
            ["cookie_secure"] = Applied(Flag),
            ["cookie_samesite"] = Applied(Choice("lax", "strict", "none")),
            ["ip_binding"] = Applied(Flag),
        }),
        ["webhooks"] = new("WebhooksConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["allow_loopback_destinations"] = Applied(Flag),
        }),
        ["session_persistence"] = new("SessionPersistenceConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["persist_capture"] = Applied(Flag),
            ["previous_keep_days"] = Applied(Whole)
                with { Check = v => (long)v is >= 0 and <= TerminalDefaults.MaxPreviousKeepDays
                    ? null : $"session_persistence.previous_keep_days must be between 0 (keep no previous sessions) and {TerminalDefaults.MaxPreviousKeepDays}, got: {v}" },
            ["previous_scrollback_lines"] = Applied(Whole)
                with { Check = v => (long)v is >= 0 and <= TerminalDefaults.MaxPreviousScrollbackLines
                    ? null : $"session_persistence.previous_scrollback_lines must be between 0 and {TerminalDefaults.MaxPreviousScrollbackLines}, got: {v}" },
            ["state_dir"] = Applied(PathText) with { Check = StateDirectory },
        }, Rule: StateDirectoryWhereNeeded),
        ["pam"] = new("PamConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["notify_socket"] = Applied(Text),
            ["mode"] = Applied(Choice("notify", "capture")),
            ["auto_session"] = Applied(Flag),
            ["auto_session_command"] = Applied(Text),
            ["relay_url"] = Applied(Text),
            ["relay_token"] = Applied(Text),
            ["capture_socket_dir"] = Applied(Text),
            ["capture_owner"] = Applied(Choice("pam_user", "hook", "none")),
            ["tenant_id"] = Applied(Text),
            ["capture_owner_hook_url"] = Applied(Text),
            ["capture_owner_hook_secret"] = Applied(Text),
            ["capture_owner_hook_timeout_s"] = Applied(Number),
            ["require_peer_uids"] = Applied(Wholes),
            ["capture_socket_mode"] = Applied(SocketMode) with { Check = CaptureSocketMode },
        }, Rule: PamRules.Require),
        ["governance"] = new("GovernanceConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["output_policy"] = Applied(Choice("off", "default", "webhook")),
            ["output_policy_webhook_url"] = Applied(Text),
            ["output_policy_webhook_secret"] = Applied(Text),
            ["output_policy_webhook_timeout_s"] = Applied(Number),
            ["policy_webhook_url"] = Applied(Text),
            ["policy_webhook_secret"] = Applied(Text),
            ["policy_webhook_timeout_s"] = Applied(Number),
            ["discovery_provider"] = Warned(Text, NoRegistry, "webhook"),
            ["registry_webhook_url"] = Refused(Text, NoRegistry),
            ["registry_webhook_secret"] = Warned(Text, NoRegistry),
            ["registry_webhook_interval_s"] = Warned(Number, NoRegistry, 60.0),
            ["authz_webhook_url"] = Applied(Text),
            ["authz_webhook_secret"] = Applied(Text),
            ["authz_webhook_timeout_s"] = Applied(Number),
            ["behavioral_audit_url"] = Refused(Text, NoAudit),
            ["behavioral_audit_secret"] = Warned(Text, NoAudit),
            ["behavioral_audit_interval_s"] = Warned(Number, NoAudit, 30.0),
            ["behavioral_max_cps"] = Warned(Number, NoAudit),
            ["behavioral_min_jitter"] = Warned(Number, NoAudit),
            ["behavioral_fail_open"] = Warned(Flag, NoAudit, false),
            ["telemetry_webhook_url"] = Refused(Text, NoTelemetry),
            ["telemetry_webhook_secret"] = Warned(Text, NoTelemetry),
            ["telemetry_webhook_timeout_s"] = Warned(Number, NoTelemetry, 2.0),
            ["external_connectors"] = Refused(Texts, "it runs no Python, which these name modules of"),
        }, Rule: GovernanceUrls),
        ["audit"] = new("AuditConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["chain_enabled"] = Applied(Flag),
            ["chain_file"] = Applied(Text),
        }, Rule: ChainFile),
        [Sessions] = new("SessionDefinition", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["session_id"] = Applied(Text),
            ["display_name"] = Applied(Text),
            ["connector_type"] = Applied(Text),
            ["connector_config"] = Applied(Table),
            ["input_mode"] = Applied(Choice("hijack", "open")),
            ["auto_start"] = Applied(Flag),
            ["tags"] = Applied(Texts),
            ["recording_enabled"] = Applied(Flag),
            ["created_at"] = Warned(Moment, "a session is as old as the server's run"),
            ["owner"] = Applied(Text),
            ["tenant_id"] = Applied(Text),
            ["visibility"] = Applied(Choice("public", "operator", "private")),
            ["ephemeral"] = Applied(Flag),
            ["presence"] = Applied(Flag),
            ["auto_transfer_idle_s"] = Applied(Whole),
            ["keystroke_queue"] = Applied(Choice("display", "replay")),
            ["keystroke_replay_confirm"] = Applied(Flag),
        }, Many: true),
        ["graphical_targets"] = new("GraphicalTargetConfig", new Dictionary<string, Setting>(StringComparer.Ordinal)
        {
            ["target_id"] = Applied(Text),
            ["tenant_id"] = Applied(Text),
            ["protocol"] = Applied(Text),
            ["target_address"] = Applied(Text),
            ["vm_name"] = Applied(Text),
            ["name"] = Applied(Text),
            ["description"] = Warned(Text, "no answer it gives holds one"),
            ["enabled"] = Applied(Flag),
            ["width"] = Applied(Whole),
            ["height"] = Applied(Whole),
            ["is_static"] = Warned(Flag, "a target of the configuration always is", false),
            ["config"] = Applied(Table),
        }, Many: true),
    };

    public static readonly IReadOnlyDictionary<string, Setting> TopLevel = new Dictionary<string, Setting>(StringComparer.Ordinal)
    {
        ["environment"] = Applied(Choice("dev", "production")),
        ["fanout_allow_unknown_members"] = Applied(Flag),
        ["session_idle_timeout_s"] = Refused(Whole, "it disconnects no idle session", 0L),
        ["session_retention_s"] = Warned(Whole, "it removes no stopped session", 0L),
        ["browser_rate_limit_per_sec"] = Applied(Number),
        ["rest_acquire_rate_limit_per_sec"] = Applied(Number),
        ["rest_send_rate_limit_per_sec"] = Applied(Number),
        ["join_screen_timeout"] = Applied(Choice("keep", "retry", "warn")),
        ["worker_frame_on_invalid"] = Applied(Choice("drop", "reject")),
        ["max_connections_per_principal"] = Applied(Whole),
        ["allow_stale_owner_role_resume"] = Applied(Flag),
        ["max_workers"] = Applied(Whole) with { Check = v => (long)v >= 1 ? null : $"max_workers must be >= 1, got: {v}" },
    };

    private static Setting Applied(SettingKind kind) => new(kind, SettingHandling.Applied);

    private static Setting Refused(SettingKind kind, string reason, object? preset = null) =>
        new(kind, SettingHandling.Refused) { Reason = reason, Default = preset };

    private static Setting Warned(SettingKind kind, string reason, object? preset = null) =>
        new(kind, SettingHandling.Warned) { Reason = reason, Default = preset };

    private static string? ScreenInterval(object value)
    {
        const double fastest = 0.25; // the settle period of a recorded screen
        var interval = (double)value;
        return interval == 0 || double.IsFinite(interval) && interval >= fastest
            ? null
            : "recording.screen_interval_s must be 0 (only screens sent to a viewer) or a finite number "
                + $"of seconds >= {ConfigLoader.PyFloat(fastest)}, got: {ConfigLoader.PyFloat(interval)}";
    }

    /// <summary>The path as <c>pathlib.Path</c> writes it, which the refusal quotes.</summary>
    private static string? StateDirectory(object value)
    {
        var path = (string)value;
        var parts = string.Join('/', path.Split('/').Where(part => part.Length > 0 && part != "."));
        return path.StartsWith('/') ? null : $"session_persistence.state_dir must be an absolute path, got: {(parts.Length == 0 ? "." : parts)}";
    }

    private static string? CaptureSocketMode(object value) =>
        (long)value is TerminalDefaults.OwnerOnlyCaptureSocketMode or TerminalDefaults.OwnerAndGroupCaptureSocketMode
            ? null : "pam.capture_socket_mode must be 0o600 or 0o660, got: " + PamRules.Octal((long)value);

    private static void ChainFile(TomlTable audit) => Need(
        audit, "chain_enabled", true, "chain_file",
        "audit.chain_enabled requires audit.chain_file (the append-only WORM log path)");

    private static void DatabaseUrl(TomlTable controlPlane) => Need(
        controlPlane, "backend", "sqlite", "database_url",
        "control_plane.database_url is required when control_plane.backend='sqlite'");

    private static void Need(TomlTable table, string key, object value, string needed, string refusal)
    {
        if (table.TryGetValue(key, out var held) && held.Equals(value)
            && !(table.TryGetValue(needed, out var text) && !string.IsNullOrWhiteSpace((string)text)))
        {
            throw new ArgumentException(refusal);
        }
    }

    private static void StateDirectoryWhereNeeded(TomlTable persistence)
    {
        var kept = persistence.TryGetValue("persist_capture", out var persist) && persist is true
            || persistence.TryGetValue("previous_keep_days", out var days) && days is > 0L;
        if (kept && !persistence.ContainsKey("state_dir"))
        {
            throw new ArgumentException(
                "session_persistence.state_dir is required when session_persistence.persist_capture "
                + "is on or session_persistence.previous_keep_days is above 0");
        }
    }

    private static void RecordingUrl(TomlTable recording) => SecureUrl.Require(recording, "recording", "webhook_url");

    private static void GovernanceUrls(TomlTable governance)
    {
        governance.TryGetValue("output_policy_webhook_url", out var endpoint);
        governance.TryGetValue("output_policy_webhook_secret", out var secret);
        if (governance.TryGetValue("output_policy", out var mode) && mode is "webhook")
        {
            if (string.IsNullOrWhiteSpace(endpoint as string))
                throw new ArgumentException("governance.output_policy requires output_policy_webhook_url");
            if (secret is string key && string.IsNullOrWhiteSpace(key))
                throw new ArgumentException("governance.output_policy_webhook_secret must not be blank");
        }
        else if (endpoint is not null || secret is not null)
        {
            throw new ArgumentException("governance.output_policy must be webhook to configure its endpoint");
        }
        if (governance.TryGetValue("output_policy_webhook_timeout_s", out var timeout)
            && Convert.ToDouble(timeout, System.Globalization.CultureInfo.InvariantCulture) is not (> 0 and <= 60))
            throw new ArgumentException("governance.output_policy_webhook_timeout_s must be in (0, 60]");
        SecureUrl.Require(governance, "governance", "output_policy_webhook_url");
        foreach (var asked in new[] { "policy", "registry", "authz", "behavioral_audit", "telemetry" })
        {
            SecureUrl.Require(governance, "governance", asked + (asked == "behavioral_audit" ? "_url" : "_webhook_url"));
        }
    }
}
