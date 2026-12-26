//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.CaptureState;

/// <summary>A file that is not a record a server wrote, or one that could not be written.</summary>
internal sealed class RecordException(string message) : Exception(message);

/// <summary>
/// One session of a login that PAM has captured, as its file holds it. Port of
/// <c>capture_record</c>: the servers of all languages read each other's files.
/// </summary>
internal sealed partial class CaptureRecord
{
    public const int FormatVersion = 1;
    private const int MaxIdBytes = 200;

    /// <summary>What a file must say: their defaults would change what a session connects to, and who may read it.</summary>
    private static readonly string[] Required = ["session_id", "connector_type", "connector_config", "owner", "tenant_id", "visibility"];

    public required SessionDefinition Definition { get; set; }
    public required string RecordingInstance { get; init; }

    public string CreatedAt { get; init; } = Timestamps.NowIso();
    public string? Screen { get; set; }
    public long Cols { get; set; }
    public long Rows { get; set; }
    public IReadOnlyList<string> Scrollback { get; set; } = [];
    public double SavedAt { get; set; }

    /// <summary>When the session ended; only a previous one has.</summary>
    public double? EndedAt { get; set; }

    /// <summary>What the file says of the session that this build does not know: a newer one of the same format wrote it.</summary>
    public IReadOnlyList<string> IgnoredKeys { get; init; } = [];

    public string SessionId => Definition.SessionId;

    /// <summary>A copy that can be changed without changing this one.</summary>
    public CaptureRecord With(SessionDefinition definition, bool withScreen = true)
    {
        var copy = (CaptureRecord)MemberwiseClone();
        copy.Definition = definition;
        if (withScreen) return copy;
        copy.Screen = null;
        copy.Scrollback = [];
        return copy;
    }

    /// <summary>What the list of previous sessions says of this one.</summary>
    public Dictionary<string, object?> Summary() => new()
    {
        ["id"] = SessionId,
        ["display_name"] = Definition.DisplayName,
        ["owner"] = Definition.Owner,
        ["tenant_id"] = Definition.TenantId,
        ["ended_at"] = EndedAt,
        ["cols"] = Cols,
        ["rows"] = Rows,
    };

    [GeneratedRegex(@"\Apam-([A-Za-z0-9_-]+)-capture-([0-9]+)-([0-9]+)\z")]
    private static partial Regex PamCaptureId();

    [GeneratedRegex(@"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,9})?(Z|[+-][0-9]{2}:[0-9]{2})\z")]
    private static partial Regex Rfc3339();

    /// <summary>The process of the login that a session's id names and when it started, or null for any other id.</summary>
    public static (long Pid, long StartTicks)? LoginOf(string sessionId) =>
        PamCaptureId().Match(sessionId) is { Success: true } named
        && Encoding.UTF8.GetByteCount(sessionId) <= MaxIdBytes
        && long.TryParse(named.Groups[2].Value, NumberStyles.None, CultureInfo.InvariantCulture, out var pid)
        && long.TryParse(named.Groups[3].Value, NumberStyles.None, CultureInfo.InvariantCulture, out var ticks)
            ? (pid, ticks)
            : null;

    /// <summary>The user a session's id names, or null for any other id.</summary>
    public static string? PamUser(string sessionId) =>
        PamCaptureId().Match(sessionId) is { Success: true } named ? named.Groups[1].Value : null;

    /// <summary>The content of the file.</summary>
    public byte[] ToJson(bool withScrollback = true)
    {
        var login = LoginOf(SessionId) ?? throw new RecordException($"not a PAM capture session: {SessionId}");
        var file = new Dictionary<string, object?>
        {
            ["format"] = FormatVersion,
            ["kind"] = EndedAt is null ? "live" : "previous",
            ["session"] = new Dictionary<string, object?>
            {
                ["session_id"] = SessionId,
                ["display_name"] = Definition.DisplayName,
                ["connector_type"] = Definition.ConnectorType,
                ["connector_config"] = Definition.ConnectorConfig,
                ["input_mode"] = Definition.InputMode,
                ["auto_start"] = Definition.AutoStart,
                ["tags"] = Definition.Tags,
                ["recording_enabled"] = Definition.RecordingEnabled,
                ["created_at"] = CreatedAt,
                ["owner"] = Definition.Owner,
                ["tenant_id"] = Definition.TenantId,
                ["visibility"] = Definition.Visibility,
                ["ephemeral"] = Definition.Ephemeral,
                ["keystroke_replay_confirm"] = Definition.KeystrokeReplayConfirm,
                ["presence"] = Definition.Presence,
                ["auto_transfer_idle_s"] = Definition.AutoTransferIdleS,
                ["keystroke_queue"] = Definition.KeystrokeQueue,
            },
            ["recording_instance"] = RecordingInstance,
            ["login"] = new Dictionary<string, object?> { ["pid"] = login.Pid, ["start_ticks"] = login.StartTicks },
            ["screen"] = Screen is null ? null : new Dictionary<string, object?> { ["ansi"] = Screen, ["cols"] = Cols, ["rows"] = Rows },
            ["scrollback"] = withScrollback ? Scrollback : [],
            ["saved_at"] = SavedAt,
        };
        if (EndedAt is { } ended) file["ended_at"] = ended;
        return JsonSerializer.SerializeToUtf8Bytes(file, Deep);
    }

    private static readonly JsonSerializerOptions Deep = new() { MaxDepth = 2 * JsonNesting.MaxDepth };

    /// <summary>What the bytes of a file say, and nothing that a server would not have written.</summary>
    /// <param name="sessionId">The session that the file is named after.</param>
    /// <param name="kind"><c>live</c> or <c>previous</c>, by the directory it is in.</param>
    public static CaptureRecord Parse(byte[] content, string sessionId, string kind)
    {
        try
        {
            _ = new UTF8Encoding(false, throwOnInvalidBytes: true).GetCharCount(content);
            using var read = JsonDocument.Parse(content);
            if (read.RootElement.ValueKind == JsonValueKind.Object) return Parse(read.RootElement, sessionId, kind);
        }
        catch (Exception unreadable) when (unreadable is JsonException or DecoderFallbackException)
        {
            // Said below.
        }

        throw new RecordException("not an object");
    }

    private static CaptureRecord Parse(JsonElement file, string sessionId, string kind)
    {
        if (Whole(Of(file, "format")) is not (>= 1 and var version)) throw new RecordException("unknown format");
        if (version > FormatVersion) throw new RecordException($"newer format: {version}");
        if (Text(Of(file, "kind")) != kind) throw new RecordException($"not a {kind} record");
        var session = Of(file, "session");
        var (definition, ignored) = Session(session, sessionId);
        var login = LoginOf(sessionId);
        if (login is null || Of(file, "login") is not { ValueKind: JsonValueKind.Object } named || Keys(named) != 2
            || (Whole(Of(named, "pid")), Whole(Of(named, "start_ticks"))) != (login.Value.Pid, login.Value.StartTicks))
        {
            throw new RecordException("login is not the one the id names");
        }

        if (Text(Of(file, "recording_instance")) is not { Length: > 0 } instance) throw new RecordException("bad recording instance");
        var record = new CaptureRecord
        {
            Definition = definition,
            RecordingInstance = instance,
            CreatedAt = Text(Of(session, "created_at")) ?? Timestamps.NowIso(),
            IgnoredKeys = ignored,
        };
        var screen = Of(file, "screen");
        if (!IsNull(screen))
        {
            if (screen.ValueKind != JsonValueKind.Object || Keys(screen) != 3
                || Text(Of(screen, "ansi")) is not { } ansi
                || Whole(Of(screen, "cols")) is not (> 0 and var cols) || Whole(Of(screen, "rows")) is not (> 0 and var rows))
            {
                throw new RecordException("bad screen");
            }

            (record.Screen, record.Cols, record.Rows) = (ansi, cols, rows);
        }

        record.Scrollback = Texts(Of(file, "scrollback")) ?? throw new RecordException("bad scrollback");
        record.SavedAt = Time(Of(file, "saved_at")) ?? throw new RecordException("bad saved_at");
        var hasEnded = file.TryGetProperty("ended_at", out var ended);
        if (hasEnded != (kind == "previous") || (hasEnded && Time(ended) is null)) throw new RecordException("bad ended_at");
        record.EndedAt = Time(ended);
        return record;
    }

    private static (SessionDefinition Definition, List<string> Ignored) Session(JsonElement session, string sessionId)
    {
        if (session.ValueKind != JsonValueKind.Object) throw new RecordException("bad session");
        foreach (var name in Required)
        {
            if (!session.TryGetProperty(name, out _)) throw new RecordException($"bad session: {name}");
        }

        if (Text(Of(session, "session_id")) != sessionId) throw new RecordException("session id is not the file's name");
        if (Text(Of(session, "connector_type")) != "pty_capture") throw new RecordException("not a capture session");
        foreach (var (name, isRight) in Fields)
        {
            if (session.TryGetProperty(name, out var value) && !isRight(value)) throw new RecordException($"bad session: {name}");
        }

        return (
            new SessionDefinition
            {
                SessionId = sessionId,
                DisplayName = Text(Of(session, "display_name")) ?? sessionId,
                ConnectorType = "pty_capture",
                ConnectorConfig = Of(session, "connector_config").EnumerateObject()
                    .ToDictionary(one => one.Name, one => UtermServer.ConfigValue(one.Value), StringComparer.Ordinal),
                InputMode = Text(Of(session, "input_mode")) ?? "open",
                AutoStart = Of(session, "auto_start").ValueKind != JsonValueKind.False,
                Tags = Texts(Of(session, "tags")) ?? [],
                RecordingEnabled = Flag(Of(session, "recording_enabled")),
                Owner = Text(Of(session, "owner")),
                TenantId = Text(Of(session, "tenant_id")),
                Visibility = Text(Of(session, "visibility"))!,
                Presence = Of(session, "presence").ValueKind == JsonValueKind.True,
                AutoTransferIdleS = Whole(Of(session, "auto_transfer_idle_s")) ?? 30,
                KeystrokeQueue = Text(Of(session, "keystroke_queue")) ?? "display",
                KeystrokeReplayConfirm = Flag(Of(session, "keystroke_replay_confirm")) ?? true,
                Ephemeral = Flag(Of(session, "ephemeral")) ?? false,
            },
            [.. session.EnumerateObject().Select(one => one.Name).Where(name => Fields.All(field => field.Name != name)).Distinct().Order(StringComparer.Ordinal)]);
    }

    /// <summary>What a session's file may say of it, in the reference's order, and which value is one.</summary>
    private static readonly (string Name, Func<JsonElement, bool> IsRight)[] Fields =
    [
        ("session_id", value => Text(value) is not null),
        ("display_name", value => Text(value) is not null),
        ("connector_type", value => Text(value) is not null),
        ("connector_config", value => value.ValueKind == JsonValueKind.Object),
        ("input_mode", value => Text(value) is "open" or "hijack"),
        ("auto_start", value => Flag(value) is not null),
        ("tags", value => Texts(value) is not null),
        ("recording_enabled", value => IsNull(value) || Flag(value) is not null),
        ("created_at", value => Text(value) is { } time && Rfc3339().IsMatch(time)
            && DateTimeOffset.TryParse(time, CultureInfo.InvariantCulture, DateTimeStyles.None, out _)),
        ("owner", value => IsNull(value) || Text(value) is not null),
        ("tenant_id", value => IsNull(value) || (Text(value) is { } tenant && TenantIds.Canonical(tenant) == tenant)),
        ("visibility", value => Text(value) is { } visibility && SessionDefinition.Visibilities.Contains(visibility)),
        ("ephemeral", value => Flag(value) is not null),
        ("keystroke_replay_confirm", value => Flag(value) is not null),
        ("presence", value => Flag(value) is not null),
        ("auto_transfer_idle_s", value => Whole(value) is not null),
        ("keystroke_queue", value => Text(value) is "display" or "replay"),
    ];

    /// <summary>The value of <paramref name="name"/>, or one without a kind.</summary>
    private static JsonElement Of(JsonElement table, string name) => table.TryGetProperty(name, out var value) ? value : default;

    private static bool IsNull(JsonElement value) => value.ValueKind is JsonValueKind.Null or JsonValueKind.Undefined;

    private static int Keys(JsonElement table) => table.EnumerateObject().Select(one => one.Name).Distinct().Count();

    private static string? Text(JsonElement value)
    {
        try
        {
            return value.ValueKind == JsonValueKind.String ? value.GetString() : null;
        }
        catch (InvalidOperationException)
        {
            // Half of a character, which no terminal's text has.
            return null;
        }
    }

    private static bool? Flag(JsonElement value) => value.ValueKind switch
    {
        JsonValueKind.True => true,
        JsonValueKind.False => false,
        _ => null,
    };

    /// <summary>A whole number that is written as one.</summary>
    private static long? Whole(JsonElement value) =>
        value.ValueKind == JsonValueKind.Number
        && long.TryParse(value.GetRawText(), NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out var whole) ? whole : null;

    private static double? Time(JsonElement value) =>
        value.ValueKind == JsonValueKind.Number && value.GetDouble() is >= 0 and < double.PositiveInfinity and var time ? time : null;

    private static List<string>? Texts(JsonElement value)
    {
        if (value.ValueKind != JsonValueKind.Array) return null;
        var texts = value.EnumerateArray().Select(Text).OfType<string>().ToList();
        return texts.Count == value.GetArrayLength() ? texts : null;
    }
}
