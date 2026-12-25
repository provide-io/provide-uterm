//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.ServerConfig;

/// <summary>What becomes of a setting.</summary>
internal enum SettingHandling
{
    /// <summary>The server acts on it.</summary>
    Applied,

    /// <summary>Ignoring it would leave a protection off or lose data, so it stops the server.</summary>
    Refused,

    /// <summary>Ignoring it is harmless, and starting says that it has no effect.</summary>
    Warned,
}

/// <summary>One setting: what it takes, and what this server does with it.</summary>
/// <param name="Kind">What its value is.</param>
/// <param name="Handling">What becomes of a value that is not the default.</param>
internal sealed record Setting(SettingKind Kind, SettingHandling Handling)
{
    /// <summary>Why it has no effect. Read by an operator, after the setting's name.</summary>
    public string Reason { get; init; } = "";

    /// <summary>What it is when nobody sets it. Kept for those that have no effect, which nothing else holds.</summary>
    public object? Default { get; init; }

    /// <summary>The values that do have an effect, when only some have none.</summary>
    public string[] Serves { get; init; } = [];

    /// <summary>What is wrong with a value of the right kind, if anything.</summary>
    public Func<object, string?>? Check { get; init; }

    /// <summary>Whether <paramref name="value"/> asks for something this server does not do.</summary>
    public bool Asks(object value) => Handling != SettingHandling.Applied
        && !value.Equals(Default)
        && !(Default is null && value is "" or System.Collections.ICollection { Count: 0 })
        && !Serves.Contains(value);
}

/// <summary>Holds a server that starts to what its settings ask for.</summary>
internal static class SettingSupport
{
    /// <summary>Refuse the settings that must not be ignored, and name those that are.</summary>
    /// <exception cref="ArgumentException">Some must not, a line each.</exception>
    public static void Require(IReadOnlyList<UnservedSetting> unserved, Action<string, Dictionary<string, object?>> warn)
    {
        var refused = unserved.Where(one => one.Setting.Handling == SettingHandling.Refused).Select(Refusal).ToList();
        if (refused.Count > 0) throw new ArgumentException(string.Join('\n', refused));
        foreach (var (name, setting, sessionId) in unserved)
        {
            var fields = new Dictionary<string, object?> { ["name"] = name, ["reason"] = setting.Reason };
            if (sessionId is not null) fields["session_id"] = sessionId;
            warn("setting_without_effect", fields);
        }
    }

    private static string Refusal(UnservedSetting one) => one.Setting.Serves is { Length: > 0 } serves
        ? $"{one.Name}: the C# server does not implement this value: it serves {string.Join(", ", serves)}"
        : $"{one.Name}: the C# server does not implement this setting: {one.Setting.Reason}";
}
