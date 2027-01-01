//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Tomlyn;
using Tomlyn.Model;
using Tomlyn.Parsing;
using Tomlyn.Syntax;

namespace Provide.Uterm.ServerConfig;

/// <summary>TOML loader for <see cref="UtermServerConfig"/>.</summary>
public static class ConfigLoader
{
    /// <summary>
    /// Load server config from a TOML path. Empty/null path returns defaults.
    /// User values deep-merge over <see cref="UtermServerConfig.Default"/>.
    /// </summary>
    public static UtermServerConfig Load(string? path)
    {
        var cfg = UtermServerConfig.Default();
        if (string.IsNullOrWhiteSpace(path))
        {
            return cfg;
        }

        if (!File.Exists(path))
        {
            throw new FileNotFoundException($"server config not found: {path}", path);
        }

        var text = File.ReadAllText(path);
        // Tomlyn's Deserialize is typed as nullable. An empty file deserializes
        // to an empty table rather than null, so the fallback is equivalent to
        // "no keys set" and leaves every default in place.
        // Checked before it is read: the reader takes the last of a key written twice.
        // The parser quotes what it stumbles over, which may be a credential, so its
        // words go no further than its place.
        if (SyntaxParser.Parse(text, path) is { HasErrors: true } malformed)
        {
            var place = malformed.Diagnostics.First(d => d.Kind == DiagnosticMessageKind.Error).Span.Start;
            throw new ArgumentException($"{path} is not valid TOML: line {place.Line + 1}, column {place.Column + 1}");
        }

        var model = TomlSerializer.Deserialize<TomlTable>(text) ?? new TomlTable();

        cfg.Unserved = SettingReader.Read(model);
        Apply(cfg, model);
        // Meant from where the file is: the server is started from wherever its operator is.
        cfg.Recording.Directory = Path.GetFullPath(cfg.Recording.Directory, Path.GetDirectoryName(Path.GetFullPath(path))!);
        cfg.Server.DerivePublicBaseUrl();
        return cfg;
    }

    /// <summary>Copy what the file says, which <see cref="SettingReader"/> has checked, over the defaults.</summary>
    private static void Apply(UtermServerConfig cfg, TomlTable root)
    {
        Take<string>(root, "environment", v => cfg.Environment = v);
        // The range of each rate is checked by its property, so that a configuration
        // that is built without a file is held to it too.
        Take<double>(root, "browser_rate_limit_per_sec", v => cfg.BrowserRateLimitPerSec = v);
        Take<double>(root, "rest_acquire_rate_limit_per_sec", v => cfg.RestAcquireRateLimitPerSec = v);
        Take<double>(root, "rest_send_rate_limit_per_sec", v => cfg.RestSendRateLimitPerSec = v);
        Take<string>(root, "join_screen_timeout", v => cfg.JoinScreenTimeout = v);
        Take<string>(root, "worker_frame_on_invalid", v => cfg.WorkerFrameOnInvalid = v);
        Take<long>(root, "max_workers", v => cfg.MaxWorkers = Clamped(v));
        Take<long>(root, "max_connections_per_principal", v => cfg.MaxConnectionsPerPrincipal = Clamped(v));
        Take<bool>(root, "fanout_allow_unknown_members", v => cfg.FanoutAllowUnknownMembers = v);
        Take<bool>(root, "allow_stale_owner_role_resume", v => cfg.AllowStaleOwnerRoleResume = v);
        Take<TomlTable>(root, "server", t => ApplyServer(cfg.Server, t));
        Take<TomlTable>(root, "auth", t => AuthLoader.Apply(cfg.Auth, t));
        Take<TomlTable>(root, "ui", t => ApplyUi(cfg.Ui, t));
        Take<TomlTable>(root, "recording", t => ApplyRecording(cfg.Recording, t));
        Take<TomlTable>(root, "profiles", t => Take<string>(t, "directory", v => cfg.Profiles.Directory = v));
        Take<TomlTable>(root, "tunnel", t => ApplyTunnel(cfg.Tunnel, t));
        Take<TomlTable>(root, "control_plane", t =>
        {
            Take<string>(t, "backend", v => cfg.ControlPlane.Backend = v);
            Take<string>(t, "database_url", v => cfg.ControlPlane.DatabaseUrl = v);
            Take<long>(t, "reap_interval_s", v => cfg.ControlPlane.ReapIntervalS = v);
            Take<long>(t, "reap_retention_s", v => cfg.ControlPlane.ReapRetentionS = v);
        });
        Take<TomlTable>(root, "pam", t =>
        {
            Take<string>(t, "mode", v => cfg.Pam.Mode = v);
            Take<string>(t, "notify_socket", v => cfg.Pam.NotifySocket = v);
            Take<List<object>>(t, "require_peer_uids", v => cfg.Pam.RequirePeerUids = v.Cast<long>().ToList());
            Take<string>(t, "capture_socket_dir", v => cfg.Pam.CaptureSocketDir = v);
            Take<long>(t, "capture_socket_mode", v => cfg.Pam.CaptureSocketMode = Clamped(v));
            Take<bool>(t, "auto_session", v => cfg.Pam.AutoSession = v);
            Take<string>(t, "auto_session_command", v => cfg.Pam.AutoSessionCommand = v);
            Take<string>(t, "relay_url", v => cfg.Pam.RelayUrl = v);
            Take<string>(t, "relay_token", v => cfg.Pam.RelayToken = v);
            Take<string>(t, "capture_owner_hook_url", v => cfg.Pam.CaptureOwnerHookUrl = v);
            Take<string>(t, "capture_owner_hook_secret", v => cfg.Pam.CaptureOwnerHookSecret = v);
            Take<double>(t, "capture_owner_hook_timeout_s", v => cfg.Pam.CaptureOwnerHookTimeoutS = v);
            Take<string>(t, "capture_owner", v => cfg.Pam.CaptureOwner = v);
            Take<string>(t, "tenant_id", v => cfg.Pam.TenantId = v);
        });
        Take<TomlTable>(root, "audit", t =>
        {
            Take<bool>(t, "chain_enabled", v => cfg.Audit.ChainEnabled = v);
            Take<string>(t, "chain_file", v => cfg.Audit.ChainFile = v);
        });
        Take<TomlTable>(root, "session_persistence", t =>
        {
            Take<bool>(t, "persist_capture", v => cfg.SessionPersistence.PersistCapture = v);
            Take<long>(t, "previous_keep_days", v => cfg.SessionPersistence.PreviousKeepDays = Clamped(v));
            Take<long>(t, "previous_scrollback_lines", v => cfg.SessionPersistence.PreviousScrollbackLines = Clamped(v));
            Take<string>(t, "state_dir", v => cfg.SessionPersistence.StateDir = v);
        });
        Take<TomlTable>(root, "security", t => ApplySecurity(cfg.Security, t));
        Take<TomlTable>(root, "governance", t => ApplyGovernance(cfg.Governance, t));
        Take<TomlTable>(root, "webhooks", t => Take<bool>(t, "allow_loopback_destinations", v => cfg.Webhooks.AllowLoopbackDestinations = v));
        Take<IEnumerable<object?>>(root, "sessions", entries => cfg.Sessions = entries.Select(entry => SessionLoader.FromTable((TomlTable)entry!)).ToList());
        Take<IEnumerable<object?>>(root, "graphical_targets", entries => cfg.GraphicalTargets = entries.Select(entry => GraphicalTarget((TomlTable)entry!)).ToList());
    }

    private static void ApplyServer(ServerBindConfig s, TomlTable t)
    {
        Take<string>(t, "host", v => s.Host = v);
        Take<long>(t, "port", v => s.Port = Clamped(v));
        Take<string>(t, "public_base_url", v => s.PublicBaseUrl = v);
        Take<string>(t, "title", v => s.Title = v);
        Take<long>(t, "max_sessions", v => s.MaxSessions = Clamped(v));
        Take<List<object>>(t, "allowed_origins", v => s.AllowedOrigins = Texts(v));
    }

    private static void ApplyUi(UiConfig ui, TomlTable t)
    {
        Take<string>(t, "app_path", v => ui.AppPath = UiPaths.Clean(v, "/app"));
        Take<string>(t, "assets_path", v => ui.AssetsPath = UiPaths.Clean(v, "/_terminal"));
        Take<string>(t, "xterm_cdn", v => ui.XtermCdn = v);
        Take<string>(t, "xterm_cdn_integrity", v => ui.XtermCdnIntegrity = v);
        Take<string>(t, "fitaddon_cdn", v => ui.FitAddonCdn = v);
        Take<string>(t, "fonts_cdn", v => ui.FontsCdn = v);
        Take<string>(t, "fitaddon_cdn_integrity", v => ui.FitAddonCdnIntegrity = v);
    }

    private static void ApplySecurity(SecurityConfig s, TomlTable t)
    {
        Take<string>(t, "mode", v => s.Mode = v);
        Take<string>(t, "csp", v => s.Csp = v);
        Take<string>(t, "hsts", v => s.Hsts = v);
        Take<string>(t, "x_frame_options", v => s.XFrameOptions = v);
        Take<string>(t, "x_content_type_options", v => s.XContentTypeOptions = v);
        Take<string>(t, "referrer_policy", v => s.ReferrerPolicy = v);
        Take<string>(t, "permissions_policy", v => s.PermissionsPolicy = v);
        Take<string>(t, "default_session_visibility", v => s.DefaultSessionVisibility = v);
        Take<bool>(t, "dev_mode_acknowledged", v => s.DevModeAcknowledged = v);
        Take<bool>(t, "block_private_connector_targets", v => s.BlockPrivateConnectorTargets = v);
        Take<bool>(t, "ushell_block_private_addresses", v => s.UshellBlockPrivateAddresses = v);
        Take<string>(t, "egress_proxy_url", v => s.EgressProxyUrl = EgressProxy.Parse(v));
    }

    private static void ApplyRecording(RecordingConfig r, TomlTable t)
    {
        Take<bool>(t, "enabled_by_default", v => r.EnabledByDefault = v);
        Take<string>(t, "directory", v => r.Directory = v);
        Take<long>(t, "max_bytes", v => r.MaxBytes = v);
        Take<long>(t, "retention_s", v => r.RetentionS = v);
        Take<string>(t, "control_channel_mode", v => r.ControlChannelMode = v);
        Take<bool>(t, "redact_sensitive", v => r.RedactSensitive = v);
        Take<string>(t, "store_type", v => r.StoreType = v);
    }

    private static void ApplyTunnel(TunnelConfig tunnel, TomlTable t)
    {
        Take<long>(t, "token_ttl_s", v => tunnel.TokenTtlS = Clamped(v));
        Take<bool>(t, "cookie_secure", v => tunnel.CookieSecure = v);
        Take<string>(t, "cookie_samesite", v => tunnel.CookieSamesite = v);
        Take<bool>(t, "ip_binding", v => tunnel.IpBinding = v);
    }

    private static void ApplyGovernance(GovernanceConfig g, TomlTable t)
    {
        Take<string>(t, "output_policy", v => g.OutputPolicy = v);
        Take<string>(t, "output_policy_webhook_url", v => g.OutputPolicyWebhookUrl = v);
        Take<string>(t, "output_policy_webhook_secret", v => g.OutputPolicyWebhookSecret = v);
        Take<double>(t, "output_policy_webhook_timeout_s", v => g.OutputPolicyWebhookTimeoutS = v);
        Take<string>(t, "policy_webhook_url", v => g.PolicyWebhookUrl = v);
        Take<string>(t, "policy_webhook_secret", v => g.PolicyWebhookSecret = v);
        Take<double>(t, "policy_webhook_timeout_s", v => g.PolicyWebhookTimeoutS = v);
        Take<string>(t, "authz_webhook_url", v => g.AuthzWebhookUrl = v);
        Take<string>(t, "authz_webhook_secret", v => g.AuthzWebhookSecret = v);
        Take<double>(t, "authz_webhook_timeout_s", v => g.AuthzWebhookTimeoutS = v);
    }

    private static GraphicalTargetDefinition GraphicalTarget(TomlTable t)
    {
        var def = new GraphicalTargetDefinition();
        Take<string>(t, "target_id", v => def.TargetId = v);
        Take<string>(t, "tenant_id", v => def.TenantId = v);
        Take<string>(t, "protocol", v => def.Protocol = v);
        Take<string>(t, "target_address", v => def.TargetAddress = v);
        Take<string>(t, "name", v => def.Name = v);
        Take<bool>(t, "enabled", v => def.Enabled = v);
        Take<long>(t, "width", v => def.Width = Clamped(v));
        Take<long>(t, "height", v => def.Height = Clamped(v));
        Take<TomlTable>(t, "config", v => def.Config = v.ToDictionary(kv => kv.Key, kv => (object?)kv.Value));
        // The short way to write it; a config table that has one wins.
        Take<string>(t, "vm_name", v => _ = v.Length > 0 && def.Config.TryAdd("vm_name", v));
        return def;
    }

    /// <summary>Hand over the value under <paramref name="key"/>, if there is one.</summary>
    internal static void Take<T>(TomlTable table, string key, Action<T> use)
    {
        if (table.TryGetValue(key, out var value)) use((T)value);
    }

    /// <summary>A number past what the server counts to is the highest it does.</summary>
    internal static int Clamped(long value) => (int)Math.Clamp(value, int.MinValue, int.MaxValue);

    internal static List<string> Texts(List<object> values) => values.ConvertAll(value => (string)value);

    /// <summary>A float as Python's repr writes it: nan, inf, a whole number keeps its .0, and exponent form for 1e-5 and 1e16.</summary>
    internal static string PyFloat(double v)
    {
        if (double.IsNaN(v)) return "nan";
        if (double.IsPositiveInfinity(v)) return "inf";
        if (double.IsNegativeInfinity(v)) return "-inf";
        // The shortest round-trip string gives both the digits and the decimal
        // exponent (taking them from different formats disagrees at a power of
        // ten); it is then laid out as CPython does: fixed notation for
        // exponents in [-4, 16), otherwise d[.ddd]e+XX with a signed exponent
        // of at least two digits. .NET's default double format is that
        // shortest string, written d[.ddd] or d[.ddd]E+XX, so splitting it at
        // the E and the point needs no test for either being absent.
        var negative = double.IsNegative(v);
        var sign = negative ? "-" : "";
        if (v == 0) return sign + "0.0";
        var parts = Math.Abs(v).ToString(System.Globalization.CultureInfo.InvariantCulture).Split('E');
        var written = parts[0];
        var scale = parts.Length > 1 ? int.Parse(parts[1], System.Globalization.CultureInfo.InvariantCulture) : 0;
        var point = written.Split('.')[0].Length + scale;
        var digits = written.Replace(".", "", StringComparison.Ordinal);
        var lead = digits.Length - digits.TrimStart('0').Length;
        point -= lead;
        digits = digits.TrimStart('0').TrimEnd('0');
        var exponent = point - 1;
        if (exponent >= -4 && exponent < 16)
        {
            if (exponent < 0) return $"{sign}0.{new string('0', -exponent - 1)}{digits}";
            var padded = digits.PadRight(exponent + 1, '0');
            var frac = padded[(exponent + 1)..];
            return $"{sign}{padded[..(exponent + 1)]}.{(frac.Length == 0 ? "0" : frac)}";
        }

        // The format's two sections sign the exponent either way, which is
        // what CPython writes: e+16, e-05.
        var tail = digits.Length > 1 ? "." + digits[1..] : "";
        return $"{sign}{digits[0]}{tail}e{exponent.ToString("+00;-00", System.Globalization.CultureInfo.InvariantCulture)}";
    }
}
