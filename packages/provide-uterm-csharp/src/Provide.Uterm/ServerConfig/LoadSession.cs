//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Screen;
using Tomlyn.Model;
using static Provide.Uterm.ServerConfig.ConfigLoader;

namespace Provide.Uterm.ServerConfig;

/// <summary>
/// Reading one <c>[[sessions]]</c> entry, the way the reference does.
///
/// The reference is <c>config_schema_session.SessionDefinition</c>: a
/// before-validator that defaults <c>display_name</c> to <c>session_id</c> and
/// sweeps every key the model does not define into <c>connector_config</c>,
/// then field defaults for everything left unsaid. Go ports the same rules in
/// <c>serverconfig/session.go</c>.
///
/// The sweep is the part that is easy to miss and expensive to omit: it is why
/// a session may carry <c>host</c>/<c>port</c>/<c>username</c> at the top level
/// of its entry at all, and it is the reason the sessions section cannot simply
/// forbid unknown keys.
/// </summary>
internal static class SessionLoader
{
    /// <summary>Build a definition from one checked <c>[[sessions]]</c> table.</summary>
    public static SessionDefinition FromTable(TomlTable table)
    {
        var def = new SessionDefinition { ConnectorConfig = CollectConnectorConfig(table) };
        Take<string>(table, "session_id", v => def.SessionId = v.Trim());
        if (def.SessionId.Length == 0)
        {
            throw new ArgumentException("session_id is required for each [[sessions]] entry");
        }

        if (Server.UtermServer.SessionIdError(def.SessionId) is { } idError)
        {
            // A configured id obeys the same rule as a created one, so its recording can always be retired.
            throw new ArgumentException($"{idError}, got: {PyText.PyRepr(def.SessionId)}");
        }

        Take<string>(table, "display_name", v => def.DisplayName = v);
        if (def.DisplayName.Length == 0) def.DisplayName = def.SessionId;
        Take<string>(table, "connector_type", v => def.ConnectorType = v.Trim());
        if (def.ConnectorType.Length == 0) def.ConnectorType = "shell";
        if (!SessionDefinition.ServerConnectorTypes.Contains(def.ConnectorType))
        {
            throw new ArgumentException(
                $"invalid connector_type for {PyText.PyRepr(def.SessionId)}: {PyText.PyRepr(def.ConnectorType)} — must be one of "
                + $"[{string.Join(", ", SessionDefinition.ServerConnectorTypes.Select(PyText.PyRepr))}]");
        }

        Take<string>(table, "visibility", v => def.Visibility = v);
        Take<string>(table, "owner", v => def.Owner = v);
        Take<string>(table, "tenant_id", v => def.TenantId = ServerAuth.TenantIds.Configured(v));
        Take<string>(table, "input_mode", v => def.InputMode = v);
        Take<bool>(table, "auto_start", v => def.AutoStart = v);
        Take<bool>(table, "recording_enabled", v => def.RecordingEnabled = v);
        Take<bool>(table, "presence", v => def.Presence = v);
        Take<long>(table, "auto_transfer_idle_s", v => def.AutoTransferIdleS = v);
        Take<string>(table, "keystroke_queue", v => def.KeystrokeQueue = v);
        Take<bool>(table, "keystroke_replay_confirm", v => def.KeystrokeReplayConfirm = v);
        Take<bool>(table, "ephemeral", v => def.Ephemeral = v);
        Take<List<object>>(table, "tags", v => def.Tags = Texts(v));
        if (def.NormalizeExternal() is { } error) throw new ArgumentException(error);
        return def;
    }

    /// <summary>
    /// The entry's <c>connector_config</c>, plus every key the model does not
    /// define. An explicit table is the base; a top-level extra lands on top of
    /// it, which is the order the reference's before-validator writes them in.
    /// </summary>
    private static Dictionary<string, object?> CollectConnectorConfig(TomlTable table)
    {
        var collected = new Dictionary<string, object?>(StringComparer.Ordinal);
        Take<TomlTable>(table, "connector_config", config =>
        {
            foreach (var pair in config) collected[pair.Key] = pair.Value;
        });
        foreach (var pair in table.Where(pair => !SettingTable.Sections[SettingTable.Sessions].Settings.ContainsKey(pair.Key)))
        {
            collected[pair.Key] = pair.Value;
        }

        return collected;
    }
}
