//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using Tomlyn;
using Tomlyn.Model;

namespace Provide.Uterm.ServerConfig;

/// <summary>What a setting's value is read as, by Pydantic's rules and in its words.</summary>
/// <param name="Name">The kind, as the reference's recorded schema names it.</param>
/// <param name="Read">What is wrong with a value, which is not named, and otherwise what it is.</param>
/// <param name="Choices">The values a literal takes.</param>
internal sealed record SettingKind(string Name, Func<object?, (string? Problem, object? Value)> Read, params string[] Choices)
{
    public static readonly SettingKind Text = new("str", value => (LaxValue.Text(value, out var text), text));
    public static readonly SettingKind Flag = new("bool", value => (LaxValue.Flag(value, out var flag), flag));
    public static readonly SettingKind Whole = new("int", value => (LaxValue.Whole(value, out var whole), whole));
    public static readonly SettingKind Number = new("float", value => (LaxValue.Number(value, out var number), number));
    public static readonly SettingKind PathText = new("path", value => (value is string ? null : "Input is not a valid path", value));
    public static readonly SettingKind Texts = ListOf(Text);
    public static readonly SettingKind Wholes = ListOf(Whole);
    public static readonly SettingKind Table = new("dict", value => (value is TomlTable ? null : "Input should be a valid dictionary", value));

    /// <summary>The SSH gateways of <c>auth.gateways</c>.</summary>
    public static readonly SettingKind Gateways = new("list", GatewayRules.Read);

    public static readonly SettingKind Moment = new("datetime", value => (
        value is TomlDateTime or long or double
            || value is string text && DateTimeOffset.TryParse(text, CultureInfo.InvariantCulture, out _)
                ? null
                : "Input should be a valid datetime",
        value));

    /// <summary>A mode no string is read as, since "432" is a mistake for "0o660".</summary>
    public static readonly SettingKind SocketMode = new("int", value =>
        (value is long ? null : "pam.capture_socket_mode must be an integer: 0o600 or 0o660", value));

    public static SettingKind Choice(params string[] choices) =>
        new("literal", value => (choices.Contains(value) ? null : "Input should be " + Either(choices), value), choices);

    private static SettingKind ListOf(SettingKind item) => new("list", value =>
    {
        if (value is not TomlArray items) return ("Input should be a valid list", null);
        var read = items.Select(item.Read).ToList();
        return (read.Find(one => one.Problem is not null).Problem, read.ConvertAll(one => one.Value!));
    });

    private static string Either(string[] choices)
    {
        var quoted = choices.Select(choice => $"'{choice}'").ToList();
        return $"{string.Join(", ", quoted[..^1])} or {quoted[^1]}";
    }
}
